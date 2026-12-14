// Dynamic Win64 guest test for windows.storage.dll ordinals:
//   #818 SHCreateFilter
//   #819 SHLoadFilterFromStream
//
// Exercises:
//   - Ordinal-only resolution (#818, #819) without named export pollution
//   - Verified dual-vtable CFilterCondition COM layout (offset 0: IFilterCondition /
//     IPersistStream / IPersist / IUnknown; offset +8: IObjectCollection / IObjectArray)
//   - Real guest Win64 ICondition + IPersistStream + IClassFactory (CoRegisterClassObject)
//     across all 3 retail allowlisted condition CLSIDs (Leaf, Compound, Not)
//   - Exact retail [MS-PROPSTORE] 1SPS + VT_STREAM (0x42) wire framing verification
//   - Nested subfilter IObjectCollection Save/Load round-trip & empty-string preservation
//   - Unaligned pointers, 0x4000 PAGE_NOACCESS guard boundaries, re-Load E_UNEXPECTED,
//     uninitialized Save E_UNEXPECTED, unknown CLSID E_INVALIDARG, unregistered CLSID
//     REGDB_E_CLASSNOTREG, corrupt streams, hostile S_OK+NULL callback output, and zero leaks.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u

#ifndef S_OK
#define S_OK ((HRESULT)0L)
#endif
#ifndef S_FALSE
#define S_FALSE ((HRESULT)1L)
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
#ifndef E_UNEXPECTED
#define E_UNEXPECTED ((HRESULT)0x8000FFFFL)
#endif
#ifndef E_INVALIDARG
#define E_INVALIDARG ((HRESULT)0x80070057L)
#endif
#ifndef E_ACCESSDENIED
#define E_ACCESSDENIED ((HRESULT)0x80070005L)
#endif
#ifndef REGDB_E_CLASSNOTREG
#define REGDB_E_CLASSNOTREG ((HRESULT)0x80040154L)
#endif
#define HR_INVALID_DATA ((HRESULT)0x8007000DL)

typedef struct _PKEY {
    GUID fmtid;
    DWORD pid;
} PKEY;

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

static const GUID k_iid_iunknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_iclassfactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersist = {
    0x0000010Cu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_ipersist_stream = {
    0x00000109u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID k_iid_icondition = {
    0x0FC988D4u, 0xC935u, 0x4B97u, {0xA9, 0x73, 0x46, 0x28, 0x2E, 0xA1, 0x75, 0xC8}};
static const GUID k_iid_ifilter_condition = {
    0xFCA2857Du, 0x1760u, 0x4AD3u, {0x8C, 0x63, 0xC9, 0xB6, 0x02, 0xFC, 0xBA, 0xEA}};
static const GUID k_iid_iobject_array = {
    0x92CA9DCDu, 0x5622u, 0x4BBAu, {0xA8, 0x05, 0x5E, 0x9F, 0x54, 0x1B, 0xD8, 0xC9}};
static const GUID k_iid_iobject_collection = {
    0x5632B1A4u, 0xE38Au, 0x400Au, {0x92, 0x8A, 0xD4, 0xCD, 0x63, 0x23, 0x02, 0x95}};
static const GUID k_fmtid_user_defined = {
    0xD5CDD505u, 0x2E9Cu, 0x101Bu, {0x93, 0x97, 0x08, 0x00, 0x2B, 0x2C, 0xF9, 0xAE}};

// Retail 3-CLSID condition allowlist (windows.storage.dll 0x180636ea8).
static const GUID k_clsid_leaf_cond = {
    0x52F15C89u, 0x5A17u, 0x48E1u, {0xBB, 0xCD, 0x46, 0xA3, 0xF8, 0x9C, 0x7C, 0xC2}};
static const GUID k_clsid_compound_cond = {
    0x116F8D13u, 0x101Eu, 0x4FA5u, {0x84, 0xD4, 0xFF, 0x82, 0x79, 0x38, 0x19, 0x35}};
static const GUID k_clsid_not_cond = {
    0x8DE9C74Cu, 0x605Au, 0x4ACDu, {0xBE, 0xE3, 0x2B, 0x22, 0x2A, 0xA2, 0xD2, 0x3D}};
static const GUID k_clsid_unknown_cond = {
    0xDEADBEEFu, 0x1111u, 0x2222u, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}};
static const GUID k_iid_bogus = {
    0x11112222u, 0x3333u, 0x4444u, {0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC}};

// Minimal Win64 COM interface vtables matching retail layout.
typedef struct g_istream g_istream;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(g_istream *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(g_istream *);
    ULONG   (WINAPI *Release)(g_istream *);
    HRESULT (WINAPI *Read)(g_istream *, void *, ULONG, ULONG *);
    HRESULT (WINAPI *Write)(g_istream *, const void *, ULONG, ULONG *);
    HRESULT (WINAPI *Seek)(g_istream *, LARGE_INTEGER, DWORD, ULARGE_INTEGER *);
    HRESULT (WINAPI *SetSize)(g_istream *, ULARGE_INTEGER);
    HRESULT (WINAPI *CopyTo)(g_istream *, g_istream *, ULARGE_INTEGER, ULARGE_INTEGER *, ULARGE_INTEGER *);
    HRESULT (WINAPI *Commit)(g_istream *, DWORD);
    HRESULT (WINAPI *Revert)(g_istream *);
    HRESULT (WINAPI *LockRegion)(g_istream *, ULARGE_INTEGER, ULARGE_INTEGER, DWORD);
    HRESULT (WINAPI *UnlockRegion)(g_istream *, ULARGE_INTEGER, ULARGE_INTEGER, DWORD);
    HRESULT (WINAPI *Stat)(g_istream *, void *, DWORD);
    HRESULT (WINAPI *Clone)(g_istream *, g_istream **);
} g_istream_vtbl;
struct g_istream { const g_istream_vtbl *vtbl; };

typedef struct g_filter g_filter;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(g_filter *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(g_filter *);
    ULONG   (WINAPI *Release)(g_filter *);
    HRESULT (WINAPI *GetClassID)(g_filter *, GUID *);
    HRESULT (WINAPI *IsDirty)(g_filter *);
    HRESULT (WINAPI *Load)(g_filter *, g_istream *);
    HRESULT (WINAPI *Save)(g_filter *, g_istream *, BOOL);
    HRESULT (WINAPI *GetSizeMax)(g_filter *, ULARGE_INTEGER *);
    HRESULT (WINAPI *GetFilterName)(g_filter *, DWORD, LPWSTR *);
    HRESULT (WINAPI *GetTypeFlags)(g_filter *, DWORD *);
    HRESULT (WINAPI *GetPropertyKey)(g_filter *, PKEY *);
    HRESULT (WINAPI *GetCondition)(g_filter *, void **);
} g_filter_vtbl;
struct g_filter { const g_filter_vtbl *vtbl; };

typedef struct g_coll g_coll;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(g_coll *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(g_coll *);
    ULONG   (WINAPI *Release)(g_coll *);
    HRESULT (WINAPI *GetCount)(g_coll *, UINT *);
    HRESULT (WINAPI *GetAt)(g_coll *, UINT, const GUID *, void **);
    HRESULT (WINAPI *AddObject)(g_coll *, void *);
    HRESULT (WINAPI *AddFromArray)(g_coll *, void *);
    HRESULT (WINAPI *RemoveObjectAt)(g_coll *, UINT);
    HRESULT (WINAPI *Clear)(g_coll *);
} g_coll_vtbl;
struct g_coll { const g_coll_vtbl *vtbl; };

// Export signatures.
typedef HRESULT (WINAPI *fn_SHCreateFilter)(
    PCWSTR pszName, PCWSTR pszInFolder, const PKEY *key, DWORD flags,
    void *pc, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *fn_SHLoadFilterFromStream)(
    g_istream *pstm, const GUID *riid, void **ppv);
typedef HRESULT (WINAPI *fn_CoInitialize)(void *);
typedef void    (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoRegisterClassObject)(
    const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_CoRevokeClassObject)(DWORD);
typedef void    (WINAPI *fn_CoTaskMemFree)(void *);
typedef g_istream *(WINAPI *fn_SHCreateMemStream)(const BYTE *, UINT);

// ---------------------------------------------------------------------------
// Real Win64 guest ICondition + IPersistStream implementation
// ---------------------------------------------------------------------------

typedef struct guest_cond guest_cond;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(guest_cond *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(guest_cond *);
    ULONG   (WINAPI *Release)(guest_cond *);
    HRESULT (WINAPI *GetClassID)(guest_cond *, GUID *);
    HRESULT (WINAPI *IsDirty)(guest_cond *);
    HRESULT (WINAPI *Load)(guest_cond *, g_istream *);
    HRESULT (WINAPI *Save)(guest_cond *, g_istream *, BOOL);
    HRESULT (WINAPI *GetSizeMax)(guest_cond *, ULARGE_INTEGER *);
    HRESULT (WINAPI *GetConditionType)(guest_cond *, DWORD *);
    HRESULT (WINAPI *Slot9)(guest_cond *);
    HRESULT (WINAPI *Slot10)(guest_cond *);
    HRESULT (WINAPI *Slot11)(guest_cond *);
    HRESULT (WINAPI *Slot12)(guest_cond *);
    HRESULT (WINAPI *Slot13)(guest_cond *);
    HRESULT (WINAPI *Slot14)(guest_cond *);
} guest_cond_vtbl;

struct guest_cond {
    const guest_cond_vtbl *vtbl;
    LONG     refs;
    GUID     clsid;
    int      support_persist;
    HRESULT  save_hr;
    HRESULT  load_hr;
    int      save_calls;
    int      load_calls;
    uint32_t payload_len;
    BYTE     payload[128];
    g_filter *reentrant_target;
    DWORD    reentrant_observed_flags;
};

static LONG g_live_conds = 0;
static LONG g_factory_creates = 0;

static HRESULT WINAPI gc_qi(guest_cond *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_INVALIDARG;
    if (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_icondition) ||
        (self->support_persist &&
         (guid_eq(riid, &k_iid_ipersist) || guid_eq(riid, &k_iid_ipersist_stream)))) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gc_add_ref(guest_cond *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI gc_release(guest_cond *self) {
    LONG r = InterlockedDecrement(&self->refs);
    if (r == 0) {
        HeapFree(GetProcessHeap(), 0, self);
        InterlockedDecrement(&g_live_conds);
    }
    return (ULONG)r;
}

static HRESULT WINAPI gc_get_class_id(guest_cond *self, GUID *out) {
    if (!out) return E_POINTER;
    *out = self->clsid;
    return S_OK;
}

static HRESULT WINAPI gc_is_dirty(guest_cond *self) {
    (void)self;
    return S_FALSE;
}

static HRESULT WINAPI gc_load(guest_cond *self, g_istream *pstm) {
    self->load_calls++;
    if (self->load_hr < 0) return self->load_hr;
    if (!pstm) return E_POINTER;
    uint32_t n = 0;
    ULONG got = 0;
    HRESULT hr = pstm->vtbl->Read(pstm, &n, 4u, &got);
    if (hr < 0 || got != 4u) return E_FAIL;
    if (n > sizeof(self->payload)) return HR_INVALID_DATA;
    if (n > 0) {
        got = 0;
        hr = pstm->vtbl->Read(pstm, self->payload, n, &got);
        if (hr < 0 || got != n) return E_FAIL;
    }
    self->payload_len = n;
    return S_OK;
}

static HRESULT WINAPI gc_save(guest_cond *self, g_istream *pstm, BOOL clear_dirty) {
    self->save_calls++;
    // Retail IUnknown_SaveKnownImplToStream (0x1800b4f24) passes fClearDirty = TRUE.
    if (!clear_dirty) return E_UNEXPECTED;
    if (self->reentrant_target) {
        g_filter *t = self->reentrant_target;
        self->reentrant_target = NULL;
        DWORD fl = 0u;
        if (t->vtbl->GetTypeFlags(t, &fl) != S_OK) return E_FAIL;
        self->reentrant_observed_flags = fl;
        if (t->vtbl->Release(t) != 0u) return E_FAIL;
    }
    if (self->save_hr < 0) return self->save_hr;
    if (!pstm) return E_POINTER;
    ULONG wrote = 0;
    HRESULT hr = pstm->vtbl->Write(pstm, &self->payload_len, 4u, &wrote);
    if (hr < 0 || wrote != 4u) return E_FAIL;
    if (self->payload_len > 0) {
        wrote = 0;
        hr = pstm->vtbl->Write(pstm, self->payload, self->payload_len, &wrote);
        if (hr < 0 || wrote != self->payload_len) return E_FAIL;
    }
    return S_OK;
}

static HRESULT WINAPI gc_get_size_max(guest_cond *self, ULARGE_INTEGER *out) {
    (void)self; (void)out;
    return E_NOTIMPL;
}

static HRESULT WINAPI gc_get_type(guest_cond *self, DWORD *out) {
    (void)self;
    if (!out) return E_POINTER;
    *out = 3u; // CT_LEAF_CONDITION
    return S_OK;
}

static HRESULT WINAPI gc_notimpl(guest_cond *self) {
    (void)self;
    return E_NOTIMPL;
}

static const guest_cond_vtbl k_gc_vtbl = {
    gc_qi, gc_add_ref, gc_release,
    gc_get_class_id, gc_is_dirty, gc_load, gc_save, gc_get_size_max,
    gc_get_type, gc_notimpl, gc_notimpl, gc_notimpl, gc_notimpl, gc_notimpl, gc_notimpl,
};

static guest_cond *new_guest_cond(const GUID *clsid, const char *tag, int persist) {
    guest_cond *c = (guest_cond *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*c));
    if (!c) return NULL;
    c->vtbl = &k_gc_vtbl;
    c->refs = 1;
    c->clsid = *clsid;
    c->support_persist = persist;
    c->save_hr = S_OK;
    c->load_hr = S_OK;
    if (tag) {
        size_t len = strlen(tag);
        if (len > sizeof(c->payload)) len = sizeof(c->payload);
        memcpy(c->payload, tag, len);
        c->payload_len = (uint32_t)len;
    }
    InterlockedIncrement(&g_live_conds);
    return c;
}

// ---------------------------------------------------------------------------
// Guest IClassFactory for CoRegisterClassObject
// ---------------------------------------------------------------------------

typedef struct guest_cf guest_cf;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(guest_cf *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(guest_cf *);
    ULONG   (WINAPI *Release)(guest_cf *);
    HRESULT (WINAPI *CreateInstance)(guest_cf *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(guest_cf *, BOOL);
} guest_cf_vtbl;

struct guest_cf {
    const guest_cf_vtbl *vtbl;
    LONG    refs;
    GUID    clsid;
    HRESULT load_hr;
};

static HRESULT WINAPI gcf_qi(guest_cf *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (riid && (guid_eq(riid, &k_iid_iunknown) || guid_eq(riid, &k_iid_iclassfactory))) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gcf_add_ref(guest_cf *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI gcf_release(guest_cf *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI gcf_create(guest_cf *self, void *outer, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (outer) return E_NOINTERFACE;
    InterlockedIncrement(&g_factory_creates);
    guest_cond *c = new_guest_cond(&self->clsid, NULL, 1);
    if (!c) return E_FAIL;
    c->load_hr = self->load_hr;
    HRESULT hr = gc_qi(c, riid, ppv);
    gc_release(c);
    return hr;
}

static HRESULT WINAPI gcf_lock(guest_cf *self, BOOL lock) {
    (void)self; (void)lock;
    return S_OK;
}

static const guest_cf_vtbl k_gcf_vtbl = {
    gcf_qi, gcf_add_ref, gcf_release, gcf_create, gcf_lock
};

// Minimal IUnknown-only object (rejects IID_ICondition and IID_IFilterCondition)
// and hostile IUnknown object returning S_OK with NULL output from QI.
typedef struct mini_obj mini_obj;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(mini_obj *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(mini_obj *);
    ULONG   (WINAPI *Release)(mini_obj *);
} mini_vtbl;

struct mini_obj {
    const mini_vtbl *vtbl;
};

static HRESULT WINAPI unk_only_qi(mini_obj *self, const GUID *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (riid && guid_eq(riid, &k_iid_iunknown)) {
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static HRESULT WINAPI hostile_null_qi(mini_obj *self, const GUID *riid, void **ppv) {
    (void)self; (void)riid;
    if (ppv) *ppv = NULL;
    return S_OK;
}

static ULONG WINAPI noop_ref(mini_obj *self) {
    (void)self;
    return 1u;
}

static const mini_vtbl k_unk_only_vtbl = { unk_only_qi, noop_ref, noop_ref };
static const mini_vtbl k_hostile_null_vtbl = { hostile_null_qi, noop_ref, noop_ref };

// Hostile object whose QI returns S_OK with a non-executable COM pointer.
typedef struct bad_ret_obj bad_ret_obj;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(bad_ret_obj *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(bad_ret_obj *);
    ULONG   (WINAPI *Release)(bad_ret_obj *);
} bad_ret_vtbl;

struct bad_ret_obj {
    const bad_ret_vtbl *vtbl;
    void *bad_target;
};

static HRESULT WINAPI bad_ret_qi(bad_ret_obj *self, const GUID *riid, void **ppv) {
    (void)riid;
    if (ppv) *ppv = self->bad_target;
    return S_OK;
}

static ULONG WINAPI bad_ret_noop(bad_ret_obj *self) {
    (void)self;
    return 1u;
}

static const bad_ret_vtbl k_bad_ret_vtbl = { bad_ret_qi, bad_ret_noop, bad_ret_noop };

// Hostile object whose QI recursively re-enters SHCreateFilter.
typedef struct rec_qi_obj rec_qi_obj;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(rec_qi_obj *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(rec_qi_obj *);
    ULONG   (WINAPI *Release)(rec_qi_obj *);
} rec_qi_vtbl;

struct rec_qi_obj {
    const rec_qi_vtbl *vtbl;
    fn_SHCreateFilter create_fn;
    PKEY pk;
    LONG calls;
};

static HRESULT WINAPI rec_qi_cb(rec_qi_obj *self, const GUID *riid, void **ppv) {
    (void)riid;
    if (ppv) *ppv = NULL;
    InterlockedIncrement(&self->calls);
    void *inner = NULL;
    HRESULT hr = self->create_fn(
        L"Rec", NULL, &self->pk, 0u, self, &k_iid_ifilter_condition, &inner);
    if (inner) ((g_filter *)inner)->vtbl->Release((g_filter *)inner);
    return hr;
}

static ULONG WINAPI rec_qi_noop(rec_qi_obj *self) {
    (void)self;
    return 1u;
}

static const rec_qi_vtbl k_rec_qi_vtbl = { rec_qi_cb, rec_qi_noop, rec_qi_noop };

static HRESULT rewind_stream(g_istream *stm) {
    LARGE_INTEGER z;
    z.QuadPart = 0;
    return stm->vtbl->Seek(stm, z, 0u /* STREAM_SEEK_SET */, NULL);
}

int main(void) {
    HMODULE ws = LoadLibraryA("windows.storage.dll");
    CHECK(ws != NULL);
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(ole != NULL);
    HMODULE shlw = LoadLibraryA("shlwapi.dll");
    CHECK(shlw != NULL);

    fn_SHCreateFilter pSHCreateFilter =
        (fn_SHCreateFilter)(void *)GetProcAddress(ws, (LPCSTR)(uintptr_t)818u);
    fn_SHLoadFilterFromStream pSHLoadFilterFromStream =
        (fn_SHLoadFilterFromStream)(void *)GetProcAddress(ws, (LPCSTR)(uintptr_t)819u);
    CHECK(pSHCreateFilter != NULL);
    CHECK(pSHLoadFilterFromStream != NULL);
    // Retail windows.storage.dll exports #818 and #819 by ordinal only.
    CHECK(GetProcAddress(ws, "SHCreateFilter") == NULL);
    CHECK(GetProcAddress(ws, "SHLoadFilterFromStream") == NULL);

    fn_CoInitialize pCoInitialize =
        (fn_CoInitialize)(void *)GetProcAddress(ole, "CoInitialize");
    fn_CoUninitialize pCoUninitialize =
        (fn_CoUninitialize)(void *)GetProcAddress(ole, "CoUninitialize");
    fn_CoRegisterClassObject pCoRegisterClassObject =
        (fn_CoRegisterClassObject)(void *)GetProcAddress(ole, "CoRegisterClassObject");
    fn_CoRevokeClassObject pCoRevokeClassObject =
        (fn_CoRevokeClassObject)(void *)GetProcAddress(ole, "CoRevokeClassObject");
    fn_CoTaskMemFree pCoTaskMemFree =
        (fn_CoTaskMemFree)(void *)GetProcAddress(ole, "CoTaskMemFree");
    fn_SHCreateMemStream pSHCreateMemStream =
        (fn_SHCreateMemStream)(void *)GetProcAddress(shlw, "SHCreateMemStream");
    CHECK(pCoInitialize && pCoUninitialize && pCoRegisterClassObject &&
          pCoRevokeClassObject && pCoTaskMemFree && pSHCreateMemStream);

    CHECK(pCoInitialize(NULL) >= 0);

    // -----------------------------------------------------------------------
    // 1. Positive creation, unaligned ABI, verified dual-vtable COM layout
    // -----------------------------------------------------------------------
    guest_cond *root_cond = new_guest_cond(&k_clsid_compound_cond, "guest-root-cond", 1);
    guest_cond *child_cond = new_guest_cond(&k_clsid_leaf_cond, "guest-child-cond", 1);
    CHECK(root_cond && child_cond);

    PKEY pk_root = {
        {0xF29F85E0u, 0x4FF9u, 0x1068u, {0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3, 0xD9}},
        4u
    };
    PKEY pk_child = {
        {0xB725F130u, 0x47EFu, 0x101Au, {0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC}},
        12u
    };

    // Unaligned input/output buffers with sentinel guard bytes.
    BYTE raw_name[64], raw_folder[64], raw_pk[sizeof(PKEY) + 2], raw_iid[sizeof(GUID) + 2];
    BYTE raw_out[sizeof(void *) + 2];
    memset(raw_name, 0xAA, sizeof(raw_name));
    memset(raw_folder, 0xBB, sizeof(raw_folder));
    memset(raw_pk, 0xCC, sizeof(raw_pk));
    memset(raw_iid, 0xDD, sizeof(raw_iid));
    memset(raw_out, 0xEE, sizeof(raw_out));

    const WCHAR k_root_name[] = L"Documents";
    const WCHAR k_root_folder[] = L"In Documents";
    memcpy(raw_name + 1, k_root_name, sizeof(k_root_name));
    memcpy(raw_folder + 1, k_root_folder, sizeof(k_root_folder));
    memcpy(raw_pk + 1, &pk_root, sizeof(pk_root));
    memcpy(raw_iid + 1, &k_iid_ifilter_condition, sizeof(GUID));

    CHECK(pSHCreateFilter(
              (PCWSTR)(void *)(raw_name + 1),
              (PCWSTR)(void *)(raw_folder + 1),
              (const PKEY *)(void *)(raw_pk + 1),
              0x09u,
              root_cond,
              (const GUID *)(void *)(raw_iid + 1),
              (void **)(void *)(raw_out + 1)) == S_OK);
    CHECK(raw_out[0] == 0xEE && raw_out[sizeof(void *) + 1] == 0xEE);

    g_filter *parent = NULL;
    memcpy(&parent, raw_out + 1, sizeof(parent));
    CHECK(parent != NULL);

    // Verify exact retail dual-vtable layout & COM identity across all 6 QITAB IIDs.
    void *p_unk0 = NULL, *p_pers = NULL, *p_pstm = NULL, *p_arr = NULL, *p_unk8 = NULL;
    g_coll *p_coll = NULL;
    void *p_bogus = (void *)(uintptr_t)0x1234u;
    CHECK(parent->vtbl->QueryInterface(parent, &k_iid_iunknown, &p_unk0) == S_OK);
    CHECK(parent->vtbl->QueryInterface(parent, &k_iid_ipersist, &p_pers) == S_OK);
    CHECK(parent->vtbl->QueryInterface(parent, &k_iid_ipersist_stream, &p_pstm) == S_OK);
    CHECK(parent->vtbl->QueryInterface(parent, &k_iid_iobject_array, &p_arr) == S_OK);
    CHECK(parent->vtbl->QueryInterface(parent, &k_iid_iobject_collection, (void **)&p_coll) == S_OK);
    CHECK(p_coll->vtbl->QueryInterface(p_coll, &k_iid_iunknown, &p_unk8) == S_OK);
    CHECK(parent->vtbl->QueryInterface(parent, &k_iid_bogus, &p_bogus) == E_NOINTERFACE);
    CHECK(p_bogus == NULL);

    CHECK(p_unk0 == (void *)parent);
    CHECK(p_pers == (void *)parent);
    CHECK(p_pstm == (void *)parent);
    CHECK(p_unk8 == (void *)parent);
    CHECK((uintptr_t)p_arr == (uintptr_t)parent + 8u);
    CHECK((void *)p_coll == p_arr);

    // Verify retail stubbed methods and IsDirty.
    GUID dummy_clsid;
    ULARGE_INTEGER dummy_sz;
    CHECK(parent->vtbl->GetClassID(parent, &dummy_clsid) == E_NOTIMPL);
    CHECK(parent->vtbl->IsDirty(parent) == S_FALSE);
    CHECK(parent->vtbl->GetSizeMax(parent, &dummy_sz) == E_NOTIMPL);
    CHECK(p_coll->vtbl->AddFromArray(p_coll, NULL) == E_NOTIMPL);
    CHECK(p_coll->vtbl->RemoveObjectAt(p_coll, 0u) == E_NOTIMPL);
    CHECK(p_coll->vtbl->Clear(p_coll) == E_NOTIMPL);

    // Verify IFilterCondition getters.
    LPWSTR s0 = NULL, s1 = NULL, s2 = (LPWSTR)(uintptr_t)0x5678u;
    CHECK(parent->vtbl->GetFilterName(parent, 0u, &s0) == S_OK && s0 != NULL);
    CHECK(wcscmp(s0, L"Documents") == 0);
    pCoTaskMemFree(s0);

    CHECK(parent->vtbl->GetFilterName(parent, 1u, &s1) == S_OK && s1 != NULL);
    CHECK(wcscmp(s1, L"In Documents") == 0);
    pCoTaskMemFree(s1);

    CHECK(parent->vtbl->GetFilterName(parent, 2u, &s2) == E_FAIL && s2 == NULL);

    DWORD got_flags = 0u;
    PKEY got_pk;
    memset(&got_pk, 0, sizeof(got_pk));
    CHECK(parent->vtbl->GetTypeFlags(parent, &got_flags) == S_OK && got_flags == 0x09u);
    CHECK(parent->vtbl->GetPropertyKey(parent, &got_pk) == S_OK);
    CHECK(guid_eq(&got_pk.fmtid, &pk_root.fmtid) && got_pk.pid == pk_root.pid);

    void *got_cond = NULL;
    CHECK(parent->vtbl->GetCondition(parent, &got_cond) == S_OK);
    CHECK(got_cond == (void *)root_cond);
    ((guest_cond *)got_cond)->vtbl->Release((guest_cond *)got_cond);

    // Verify IObjectCollection operations + non-IFilterCondition rejection.
    UINT count = 99u;
    CHECK(p_coll->vtbl->GetCount(p_coll, &count) == S_OK && count == 0u);
    void *got_at = (void *)(uintptr_t)1u;
    CHECK(p_coll->vtbl->GetAt(p_coll, 0u, &k_iid_ifilter_condition, &got_at) == E_FAIL);
    CHECK(got_at == NULL);

    mini_obj unk_only = { &k_unk_only_vtbl };
    CHECK(p_coll->vtbl->AddObject(p_coll, &unk_only) == E_NOINTERFACE);

    g_filter *child = NULL;
    CHECK(pSHCreateFilter(
              L"Big", NULL, &pk_child, 0x03u, child_cond,
              &k_iid_ifilter_condition, (void **)&child) == S_OK);
    CHECK(child != NULL);
    LPWSTR no_folder = (LPWSTR)(uintptr_t)0x99u;
    CHECK(child->vtbl->GetFilterName(child, 1u, &no_folder) == E_FAIL && no_folder == NULL);

    CHECK(p_coll->vtbl->AddObject(p_coll, child) == S_OK);
    CHECK(p_coll->vtbl->GetCount(p_coll, &count) == S_OK && count == 1u);
    CHECK(p_coll->vtbl->GetAt(p_coll, 0u, &k_iid_ifilter_condition, &got_at) == S_OK);
    CHECK(got_at == (void *)child);
    ((g_filter *)got_at)->vtbl->Release((g_filter *)got_at);

    ((g_filter *)p_unk0)->vtbl->Release((g_filter *)p_unk0);
    ((g_filter *)p_pers)->vtbl->Release((g_filter *)p_pers);
    ((g_filter *)p_pstm)->vtbl->Release((g_filter *)p_pstm);
    ((g_coll *)p_arr)->vtbl->Release((g_coll *)p_arr);
    ((g_filter *)p_unk8)->vtbl->Release((g_filter *)p_unk8);
    p_coll->vtbl->Release(p_coll);

    // -----------------------------------------------------------------------
    // 2. Retail IPersistStream::Save -> wire header check -> #819 Load round-trip
    // -----------------------------------------------------------------------
    g_istream *stm = pSHCreateMemStream(NULL, 0u);
    CHECK(stm != NULL);
    CHECK(parent->vtbl->Save(parent, stm, TRUE) == S_OK);
    CHECK(root_cond->save_calls == 1 && child_cond->save_calls == 1);

    // Inspect raw retail [MS-PROPSTORE] 1SPS stream framing.
    CHECK(rewind_stream(stm) == S_OK);
    BYTE hdr[28];
    ULONG hdr_read = 0u;
    CHECK(stm->vtbl->Read(stm, hdr, sizeof(hdr), &hdr_read) == S_OK && hdr_read == sizeof(hdr));
    CHECK(hdr[8] == '1' && hdr[9] == 'S' && hdr[10] == 'P' && hdr[11] == 'S');
    CHECK(memcmp(hdr + 12, &k_fmtid_user_defined, sizeof(GUID)) == 0);

    // Before registering class factories, #819 must honestly return REGDB_E_CLASSNOTREG.
    CHECK(rewind_stream(stm) == S_OK);
    g_filter *unreg_loaded = (g_filter *)(uintptr_t)1u;
    CHECK(pSHLoadFilterFromStream(stm, &k_iid_ifilter_condition, (void **)&unreg_loaded) ==
          REGDB_E_CLASSNOTREG);
    CHECK(unreg_loaded == NULL);

    // Register real Win64 guest class factories for all 3 retail allowlisted condition CLSIDs.
    guest_cf cf_leaf, cf_compound, cf_not;
    memset(&cf_leaf, 0, sizeof(cf_leaf));
    memset(&cf_compound, 0, sizeof(cf_compound));
    memset(&cf_not, 0, sizeof(cf_not));
    cf_leaf.vtbl = &k_gcf_vtbl;     cf_leaf.refs = 1;     cf_leaf.clsid = k_clsid_leaf_cond;         cf_leaf.load_hr = S_OK;
    cf_compound.vtbl = &k_gcf_vtbl; cf_compound.refs = 1; cf_compound.clsid = k_clsid_compound_cond; cf_compound.load_hr = S_OK;
    cf_not.vtbl = &k_gcf_vtbl;      cf_not.refs = 1;      cf_not.clsid = k_clsid_not_cond;           cf_not.load_hr = S_OK;
    DWORD ck_leaf = 0, ck_compound = 0, ck_not = 0;
    CHECK(pCoRegisterClassObject(&k_clsid_leaf_cond,     &cf_leaf,     1u, 1u, &ck_leaf) == S_OK);
    CHECK(pCoRegisterClassObject(&k_clsid_compound_cond, &cf_compound, 1u, 1u, &ck_compound) == S_OK);
    CHECK(pCoRegisterClassObject(&k_clsid_not_cond,      &cf_not,      1u, 1u, &ck_not) == S_OK);

    CHECK(rewind_stream(stm) == S_OK);
    g_filter *loaded = NULL;
    CHECK(pSHLoadFilterFromStream(stm, &k_iid_ifilter_condition, (void **)&loaded) == S_OK);
    CHECK(loaded != NULL);
    CHECK(g_factory_creates == 2);

    // Second Load on already-initialized filter must return E_UNEXPECTED (retail 0x1803cc7ac).
    CHECK(rewind_stream(stm) == S_OK);
    CHECK(loaded->vtbl->Load(loaded, stm) == E_UNEXPECTED);

    // Verify restored parent & guest ICondition payload.
    CHECK(loaded->vtbl->GetFilterName(loaded, 0u, &s0) == S_OK && wcscmp(s0, L"Documents") == 0);
    pCoTaskMemFree(s0);
    CHECK(loaded->vtbl->GetFilterName(loaded, 1u, &s1) == S_OK && wcscmp(s1, L"In Documents") == 0);
    pCoTaskMemFree(s1);
    CHECK(loaded->vtbl->GetTypeFlags(loaded, &got_flags) == S_OK && got_flags == 0x09u);
    CHECK(loaded->vtbl->GetPropertyKey(loaded, &got_pk) == S_OK &&
          guid_eq(&got_pk.fmtid, &pk_root.fmtid) && got_pk.pid == pk_root.pid);

    void *lc_raw = NULL;
    CHECK(loaded->vtbl->GetCondition(loaded, &lc_raw) == S_OK && lc_raw != NULL);
    CHECK(lc_raw != (void *)root_cond);
    guest_cond *lc = (guest_cond *)lc_raw;
    CHECK(guid_eq(&lc->clsid, &k_clsid_compound_cond));
    CHECK(lc->load_calls == 1);
    CHECK(lc->payload_len == strlen("guest-root-cond") &&
          memcmp(lc->payload, "guest-root-cond", lc->payload_len) == 0);
    lc->vtbl->Release(lc);

    // Verify restored nested child subfilter & its guest ICondition payload.
    g_coll *l_coll = NULL;
    CHECK(loaded->vtbl->QueryInterface(loaded, &k_iid_iobject_array, (void **)&l_coll) == S_OK);
    CHECK(l_coll->vtbl->GetCount(l_coll, &count) == S_OK && count == 1u);
    g_filter *l_child = NULL;
    CHECK(l_coll->vtbl->GetAt(l_coll, 0u, &k_iid_ifilter_condition, (void **)&l_child) == S_OK);
    CHECK(l_child->vtbl->GetFilterName(l_child, 0u, &s0) == S_OK && wcscmp(s0, L"Big") == 0);
    pCoTaskMemFree(s0);
    CHECK(l_child->vtbl->GetFilterName(l_child, 1u, &s1) == E_FAIL && s1 == NULL);
    CHECK(l_child->vtbl->GetTypeFlags(l_child, &got_flags) == S_OK && got_flags == 0x03u);
    CHECK(l_child->vtbl->GetPropertyKey(l_child, &got_pk) == S_OK &&
          guid_eq(&got_pk.fmtid, &pk_child.fmtid) && got_pk.pid == pk_child.pid);

    void *lcc_raw = NULL;
    CHECK(l_child->vtbl->GetCondition(l_child, &lcc_raw) == S_OK && lcc_raw != NULL);
    guest_cond *lcc = (guest_cond *)lcc_raw;
    CHECK(guid_eq(&lcc->clsid, &k_clsid_leaf_cond));
    CHECK(lcc->load_calls == 1);
    CHECK(lcc->payload_len == strlen("guest-child-cond") &&
          memcmp(lcc->payload, "guest-child-cond", lcc->payload_len) == 0);
    lcc->vtbl->Release(lcc);

    l_child->vtbl->Release(l_child);
    l_coll->vtbl->Release(l_coll);
    loaded->vtbl->Release(loaded);

    // Uninitialized creation (pszName == NULL) -> Save fails E_UNEXPECTED, then Load succeeds.
    g_filter *uninit = NULL;
    CHECK(pSHCreateFilter(NULL, NULL, NULL, 0u, NULL,
                          &k_iid_ifilter_condition, (void **)&uninit) == S_OK);
    g_istream *scratch_stm = pSHCreateMemStream(NULL, 0u);
    CHECK(uninit->vtbl->Save(uninit, scratch_stm, FALSE) == E_UNEXPECTED);
    scratch_stm->vtbl->Release(scratch_stm);
    CHECK(rewind_stream(stm) == S_OK);
    CHECK(uninit->vtbl->Load(uninit, stm) == S_OK);
    CHECK(uninit->vtbl->GetFilterName(uninit, 0u, &s0) == S_OK && wcscmp(s0, L"Documents") == 0);
    pCoTaskMemFree(s0);
    uninit->vtbl->Release(uninit);

    // Empty non-NULL Name and InFolder round-trip with CLSID_NotCondition.
    guest_cond *not_cond = new_guest_cond(&k_clsid_not_cond, "not-payload", 1);
    g_filter *empty_f = NULL;
    CHECK(pSHCreateFilter(L"", L"", &pk_root, 0u, not_cond,
                          &k_iid_ifilter_condition, (void **)&empty_f) == S_OK);
    g_istream *empty_f_stm = pSHCreateMemStream(NULL, 0u);
    CHECK(empty_f->vtbl->Save(empty_f, empty_f_stm, TRUE) == S_OK);
    CHECK(rewind_stream(empty_f_stm) == S_OK);
    g_filter *empty_f2 = NULL;
    CHECK(pSHLoadFilterFromStream(empty_f_stm, &k_iid_ifilter_condition, (void **)&empty_f2) == S_OK);
    CHECK(empty_f2->vtbl->GetFilterName(empty_f2, 0u, &s0) == S_OK && wcscmp(s0, L"") == 0);
    pCoTaskMemFree(s0);
    CHECK(empty_f2->vtbl->GetFilterName(empty_f2, 1u, &s1) == S_OK && wcscmp(s1, L"") == 0);
    pCoTaskMemFree(s1);
    empty_f2->vtbl->Release(empty_f2);
    empty_f->vtbl->Release(empty_f);
    not_cond->vtbl->Release(not_cond);

    // Failing guest ICondition::Load propagates exact HRESULT.
    cf_not.load_hr = E_ACCESSDENIED;
    CHECK(rewind_stream(empty_f_stm) == S_OK);
    g_filter *fail_load = (g_filter *)(uintptr_t)1u;
    CHECK(pSHLoadFilterFromStream(empty_f_stm, &k_iid_ifilter_condition, (void **)&fail_load) ==
          E_ACCESSDENIED);
    CHECK(fail_load == NULL);
    cf_not.load_hr = S_OK;
    empty_f_stm->vtbl->Release(empty_f_stm);

    // -----------------------------------------------------------------------
    // 3. Negative guards: unknown CLSID, no IPersistStream, Save failure,
    //    hostile QI, corrupt streams, and PAGE_NOACCESS guard boundaries
    // -----------------------------------------------------------------------
    guest_cond *bad_clsid_cond = new_guest_cond(&k_clsid_unknown_cond, "x", 1);
    g_filter *f_bad_clsid = NULL;
    CHECK(pSHCreateFilter(L"BadClsid", NULL, &pk_root, 0u, bad_clsid_cond,
                          &k_iid_ifilter_condition, (void **)&f_bad_clsid) == S_OK);
    g_istream *neg_stm = pSHCreateMemStream(NULL, 0u);
    CHECK(f_bad_clsid->vtbl->Save(f_bad_clsid, neg_stm, TRUE) == E_INVALIDARG);
    f_bad_clsid->vtbl->Release(f_bad_clsid);
    bad_clsid_cond->vtbl->Release(bad_clsid_cond);

    guest_cond *no_pers_cond = new_guest_cond(&k_clsid_leaf_cond, "x", 0);
    g_filter *f_no_pers = NULL;
    CHECK(pSHCreateFilter(L"NoPersist", NULL, &pk_root, 0u, no_pers_cond,
                          &k_iid_ifilter_condition, (void **)&f_no_pers) == S_OK);
    CHECK(f_no_pers->vtbl->Save(f_no_pers, neg_stm, TRUE) == E_NOINTERFACE);
    f_no_pers->vtbl->Release(f_no_pers);
    no_pers_cond->vtbl->Release(no_pers_cond);

    guest_cond *err_save_cond = new_guest_cond(&k_clsid_leaf_cond, "x", 1);
    err_save_cond->save_hr = E_ACCESSDENIED;
    g_filter *f_err_save = NULL;
    CHECK(pSHCreateFilter(L"ErrSave", NULL, &pk_root, 0u, err_save_cond,
                          &k_iid_ifilter_condition, (void **)&f_err_save) == S_OK);
    CHECK(f_err_save->vtbl->Save(f_err_save, neg_stm, TRUE) == E_ACCESSDENIED);
    f_err_save->vtbl->Release(f_err_save);
    err_save_cond->vtbl->Release(err_save_cond);

    // Hostile ICondition returning S_OK with NULL output from QI.
    mini_obj hostile_cond = { &k_hostile_null_vtbl };
    void *h_out = (void *)(uintptr_t)1u;
    CHECK(pSHCreateFilter(L"Hostile", NULL, &pk_root, 0u, &hostile_cond,
                          &k_iid_ifilter_condition, &h_out) == E_FAIL);
    CHECK(h_out == NULL);

    // Null / empty / corrupt streams.
    CHECK(pSHCreateFilter(NULL, NULL, NULL, 0u, NULL, &k_iid_ifilter_condition, NULL) == E_POINTER);
    CHECK(pSHCreateFilter(NULL, NULL, NULL, 0u, NULL, NULL, &h_out) == E_INVALIDARG);
    CHECK(pSHLoadFilterFromStream(NULL, &k_iid_ifilter_condition, NULL) == E_POINTER);
    CHECK(pSHLoadFilterFromStream(NULL, &k_iid_ifilter_condition, &h_out) == E_POINTER);
    CHECK(pSHLoadFilterFromStream(NULL, NULL, &h_out) == E_INVALIDARG);
    CHECK(pSHLoadFilterFromStream(neg_stm, &k_iid_ifilter_condition, &h_out) == E_FAIL);
    neg_stm->vtbl->Release(neg_stm);

    BYTE bogus_bytes[28];
    memset(bogus_bytes, 0, sizeof(bogus_bytes));
    bogus_bytes[0] = 24u;
    bogus_bytes[4] = 20u;
    bogus_bytes[8] = 'N'; bogus_bytes[9] = 'O'; bogus_bytes[10] = 'P'; bogus_bytes[11] = 'E';
    g_istream *bad_stm = pSHCreateMemStream(bogus_bytes, sizeof(bogus_bytes));
    CHECK(pSHLoadFilterFromStream(bad_stm, &k_iid_ifilter_condition, &h_out) == HR_INVALID_DATA);
    bad_stm->vtbl->Release(bad_stm);

    // PAGE_NOACCESS guard-boundary probes.
    BYTE *guard_mem = (BYTE *)VirtualAlloc(
        NULL, 2u * PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_mem != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_mem + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *boundary = guard_mem + PAGE_STRIDE;

    // Unterminated wide name running into PAGE_NOACCESS.
    WCHAR *unterm = (WCHAR *)(void *)(boundary - 6u);
    unterm[0] = L'A'; unterm[1] = L'B'; unterm[2] = L'C';
    CHECK(pSHCreateFilter(unterm, NULL, &pk_root, 0u, root_cond,
                          &k_iid_ifilter_condition, &h_out) == E_INVALIDARG);
    // PROPERTYKEY straddling PAGE_NOACCESS.
    CHECK(pSHCreateFilter(L"Ok", NULL, (const PKEY *)(void *)(boundary - 4u), 0u, root_cond,
                          &k_iid_ifilter_condition, &h_out) == E_INVALIDARG);
    // IID straddling PAGE_NOACCESS.
    CHECK(pSHCreateFilter(L"Ok", NULL, &pk_root, 0u, root_cond,
                          (const GUID *)(void *)(boundary - 4u), &h_out) == E_INVALIDARG);
    // ppv straddling PAGE_NOACCESS.
    CHECK(pSHCreateFilter(L"Ok", NULL, &pk_root, 0u, root_cond,
                          &k_iid_ifilter_condition, (void **)(void *)(boundary - 2u)) == E_POINTER);
    CHECK(pSHLoadFilterFromStream(stm, &k_iid_ifilter_condition,
                                  (void **)(void *)(boundary - 2u)) == E_POINTER);
    CHECK(VirtualFree(guard_mem, 0, MEM_RELEASE));

    // -----------------------------------------------------------------------
    // 4. Forged dual-vtable headers, header/output aliasing, non-exec COM,
    //    reentrant Release pinning, and recursive/DAG cumulative work bounds
    // -----------------------------------------------------------------------
    g_coll *p_coll_alias = NULL;
    CHECK(parent->vtbl->QueryInterface(
              parent, &k_iid_iobject_collection, (void **)&p_coll_alias) == S_OK);
    CHECK((uintptr_t)p_coll_alias == (uintptr_t)parent + 8u);

    typedef struct {
        const g_filter_vtbl *vtbl_filter;
        const g_coll_vtbl   *vtbl_coll;
    } forged_filter;
    forged_filter forged;
    forged.vtbl_filter = parent->vtbl;
    forged.vtbl_coll = p_coll_alias->vtbl;
    g_filter *forged0 = (g_filter *)(void *)&forged;
    g_coll *forged8 = (g_coll *)(void *)&forged.vtbl_coll;

    void *f_out = (void *)(uintptr_t)0x1234u;
    LPWSTR f_str = (LPWSTR)(uintptr_t)0x1234u;
    CHECK(forged0->vtbl->QueryInterface(forged0, &k_iid_iunknown, &f_out) == E_POINTER &&
          f_out == NULL);
    CHECK(forged0->vtbl->AddRef(forged0) == 0u);
    CHECK(forged0->vtbl->Release(forged0) == 0u);
    CHECK(forged0->vtbl->GetClassID(forged0, &dummy_clsid) == E_POINTER);
    CHECK(forged0->vtbl->IsDirty(forged0) == E_POINTER);
    CHECK(forged0->vtbl->GetSizeMax(forged0, &dummy_sz) == E_POINTER);
    CHECK(forged0->vtbl->Load(forged0, stm) == E_POINTER);
    CHECK(forged0->vtbl->Save(forged0, stm, TRUE) == E_POINTER);
    CHECK(forged0->vtbl->GetFilterName(forged0, 0u, &f_str) == E_POINTER && f_str == NULL);
    CHECK(forged0->vtbl->GetTypeFlags(forged0, &got_flags) == E_POINTER);
    CHECK(forged0->vtbl->GetPropertyKey(forged0, &got_pk) == E_POINTER);
    f_out = (void *)(uintptr_t)0x1234u;
    CHECK(forged0->vtbl->GetCondition(forged0, &f_out) == E_POINTER && f_out == NULL);

    f_out = (void *)(uintptr_t)0x1234u;
    CHECK(forged8->vtbl->QueryInterface(forged8, &k_iid_iunknown, &f_out) == E_POINTER &&
          f_out == NULL);
    CHECK(forged8->vtbl->AddRef(forged8) == 0u);
    CHECK(forged8->vtbl->Release(forged8) == 0u);
    CHECK(forged8->vtbl->GetCount(forged8, &count) == E_POINTER);
    f_out = (void *)(uintptr_t)0x1234u;
    CHECK(forged8->vtbl->GetAt(forged8, 0u, &k_iid_ifilter_condition, &f_out) == E_POINTER &&
          f_out == NULL);
    CHECK(forged8->vtbl->AddObject(forged8, child) == E_POINTER);
    CHECK(forged8->vtbl->AddFromArray(forged8, NULL) == E_POINTER);
    CHECK(forged8->vtbl->RemoveObjectAt(forged8, 0u) == E_POINTER);
    CHECK(forged8->vtbl->Clear(forged8) == E_POINTER);

    // Header/output aliasing rejected across all output methods without corrupting live header.
    CHECK(parent->vtbl->QueryInterface(parent, &k_iid_iunknown, (void **)(void *)parent) ==
          E_POINTER);
    CHECK(parent->vtbl->QueryInterface(parent, &k_iid_iunknown, (void **)(void *)p_coll_alias) ==
          E_POINTER);
    CHECK(p_coll_alias->vtbl->QueryInterface(
              p_coll_alias, &k_iid_iunknown, (void **)(void *)parent) == E_POINTER);
    CHECK(forged0->vtbl->QueryInterface(forged0, &k_iid_iunknown, (void **)(void *)parent) ==
          E_POINTER);
    CHECK(parent->vtbl->GetFilterName(parent, 0u, (LPWSTR *)(void *)parent) == E_POINTER);
    CHECK(parent->vtbl->GetTypeFlags(parent, (DWORD *)(void *)parent) == E_POINTER);
    CHECK(parent->vtbl->GetPropertyKey(parent, (PKEY *)(void *)parent) == E_POINTER);
    CHECK(parent->vtbl->GetCondition(parent, (void **)(void *)p_coll_alias) == E_POINTER);
    CHECK(p_coll_alias->vtbl->GetCount(p_coll_alias, (UINT *)(void *)p_coll_alias) == E_POINTER);
    CHECK(p_coll_alias->vtbl->GetAt(
              p_coll_alias, 0u, &k_iid_ifilter_condition, (void **)(void *)parent) == E_POINTER);
    CHECK(pSHCreateFilter(NULL, NULL, NULL, 0u, NULL, &k_iid_ifilter_condition,
                          (void **)(void *)parent) == E_POINTER);
    CHECK(pSHLoadFilterFromStream(stm, &k_iid_ifilter_condition,
                                  (void **)(void *)p_coll_alias) == E_POINTER);

    // Live filter survived all alias probes intact.
    got_flags = 0u;
    count = 0u;
    CHECK(parent->vtbl->GetTypeFlags(parent, &got_flags) == S_OK && got_flags == 0x09u);
    CHECK(p_coll_alias->vtbl->GetCount(p_coll_alias, &count) == S_OK && count == 1u);

    // riid/ppv aliasing on normal guest memory succeeds cleanly.
    union {
        GUID g;
        void *p;
    } alias_qi;
    alias_qi.g = k_iid_ifilter_condition;
    CHECK(parent->vtbl->QueryInterface(parent, &alias_qi.g, &alias_qi.p) == S_OK);
    CHECK(alias_qi.p == (void *)parent);
    ((g_filter *)alias_qi.p)->vtbl->Release((g_filter *)alias_qi.p);
    p_coll_alias->vtbl->Release(p_coll_alias);

    // Non-executable RW vtable targets rejected (never invoked or retained).
    void **rw_mem = (void **)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(rw_mem != NULL);
    void *non_exec_target = (void *)(rw_mem + 16);
    rw_mem[0] = non_exec_target;
    rw_mem[1] = non_exec_target;
    rw_mem[2] = non_exec_target;
    rw_mem[3] = non_exec_target;
    rw_mem[4] = non_exec_target;
    rw_mem[8] = (void *)rw_mem;
    void *bad_exec_obj = (void *)&rw_mem[8];

    h_out = (void *)(uintptr_t)1u;
    CHECK(pSHCreateFilter(L"BadExec", NULL, &pk_root, 0u, bad_exec_obj,
                          &k_iid_ifilter_condition, &h_out) == E_POINTER);
    CHECK(h_out == NULL);
    CHECK(pSHLoadFilterFromStream((g_istream *)bad_exec_obj,
                                  &k_iid_ifilter_condition, &h_out) == E_POINTER);
    CHECK(parent->vtbl->Save(parent, (g_istream *)bad_exec_obj, TRUE) == E_POINTER);

    bad_ret_obj bad_ret = { &k_bad_ret_vtbl, bad_exec_obj };
    h_out = (void *)(uintptr_t)1u;
    CHECK(pSHCreateFilter(L"BadRet", NULL, &pk_root, 0u, &bad_ret,
                          &k_iid_ifilter_condition, &h_out) == E_POINTER);
    CHECK(h_out == NULL);
    CHECK(VirtualFree(rw_mem, 0, MEM_RELEASE));

    // Reentrant Save callback invoking GetTypeFlags + releasing last external filter ref.
    guest_cond *re_cond = new_guest_cond(&k_clsid_leaf_cond, "reentrant", 1);
    CHECK(re_cond != NULL);
    g_filter *re_filt = NULL;
    CHECK(pSHCreateFilter(L"ReSave", NULL, &pk_root, 0x55u, re_cond,
                          &k_iid_ifilter_condition, (void **)&re_filt) == S_OK);
    re_cond->reentrant_target = re_filt;
    g_istream *re_stm = pSHCreateMemStream(NULL, 0u);
    CHECK(re_stm != NULL);
    CHECK(re_filt->vtbl->Save(re_filt, re_stm, TRUE) == S_OK);
    CHECK(re_cond->reentrant_observed_flags == 0x55u);
    re_stm->vtbl->Release(re_stm);
    re_cond->vtbl->Release(re_cond);

    // Bounded recursive callback reentry via QI -> SHCreateFilter.
    rec_qi_obj rec_obj = { &k_rec_qi_vtbl, pSHCreateFilter, pk_root, 0 };
    h_out = (void *)(uintptr_t)1u;
    CHECK(pSHCreateFilter(L"Rec", NULL, &pk_root, 0u, &rec_obj,
                          &k_iid_ifilter_condition, &h_out) == E_FAIL);
    CHECK(h_out == NULL);
    CHECK(rec_obj.calls > 0 && rec_obj.calls <= 32);

    // DAG Save cumulative work bound (depth 10 < 32, 2^9 = 512 > 256).
    g_filter *dag[10];
    for (int i = 0; i < 10; ++i) {
        dag[i] = NULL;
        CHECK(pSHCreateFilter(L"Dag", NULL, &pk_root, (DWORD)i, root_cond,
                              &k_iid_ifilter_condition, (void **)&dag[i]) == S_OK);
    }
    for (int i = 0; i < 9; ++i) {
        g_coll *dc = NULL;
        CHECK(dag[i]->vtbl->QueryInterface(
                  dag[i], &k_iid_iobject_collection, (void **)&dc) == S_OK);
        CHECK(dc->vtbl->AddObject(dc, dag[i + 1]) == S_OK);
        CHECK(dc->vtbl->AddObject(dc, dag[i + 1]) == S_OK);
        dc->vtbl->Release(dc);
    }
    g_istream *dag_stm = pSHCreateMemStream(NULL, 0u);
    CHECK(dag_stm != NULL);
    CHECK(dag[0]->vtbl->Save(dag[0], dag_stm, TRUE) == E_FAIL);
    dag_stm->vtbl->Release(dag_stm);
    for (int i = 0; i < 10; ++i) {
        dag[i]->vtbl->Release(dag[i]);
    }

    // Clean up and verify zero guest condition leaks.
    CHECK(pCoRevokeClassObject(ck_not) == S_OK);
    CHECK(pCoRevokeClassObject(ck_compound) == S_OK);
    CHECK(pCoRevokeClassObject(ck_leaf) == S_OK);

    stm->vtbl->Release(stm);
    child->vtbl->Release(child);
    parent->vtbl->Release(parent);
    child_cond->vtbl->Release(child_cond);
    root_cond->vtbl->Release(root_cond);

    CHECK(g_live_conds == 0);
    pCoUninitialize();
    CHECK(FreeLibrary(shlw));
    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(ws));

    puts("PASS zero_filter226");
    return 0;
}
