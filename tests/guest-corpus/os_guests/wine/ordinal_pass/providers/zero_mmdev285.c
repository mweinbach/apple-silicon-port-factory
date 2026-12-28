// Dynamic Win64 guest test for verified retail x64 mmdevapi.dll ordinal #6
// (Ord6_CreateDeviceProducer, MMDevAPI.DLL 10.0.10240.16384, RVA 0x40ee0):
//   CLSID {06cca63e-9941-441b-b004-39f999ada412}
//   IID   {8079001f-4cbb-4eb9-85df-a7e5eb250e7d} (14-slot vtable 0x1800529e8)
//
// Exercises the guest-local MMDevice endpoint producer lifecycle backed by
// virtual HKLM MMDevices registry keys, #4 property stores, #10/#11/#12
// notifications, DefaultDeviceHeuristics ranking, #16 DllCanUnloadNow, and
// private COM hardening (copied/tampered devices, external/forged COM objects,
// cross-producer ownership, header-overlap outputs, and stale producers).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define ORD(m, n) ((void *)GetProcAddress((m), MAKEINTRESOURCEA(n)))
#define SYM(m, name) ((void *)GetProcAddress((m), #name))

#define M285_VT_UI4  19u
#define M285_VT_UI8  21u
#define M285_VT_BLOB 65u

#define M285_STGM_READ      0u
#define M285_STGM_READWRITE 2u

#define M285_STATE_ACTIVE     1u
#define M285_STATE_DISABLED   2u
#define M285_STATE_NOTPRESENT 4u

#define M285_NOTIFY_MASK    0x0400u
#define M285_EV_STATE       1u
#define M285_EV_ADDED       2u
#define M285_EV_REMOVED     3u
#define M285_EV_DEFAULT     4u

#define M285_HR_FILE_NOT_FOUND ((HRESULT)0x80070002L)

typedef struct {
    GUID fmtid;
    DWORD pid;
} M285_PKEY;
_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");
_Static_assert(sizeof(M285_PKEY) == 20, "Win64 PROPERTYKEY size");

typedef struct {
    WORD vt;
    WORD r1;
    WORD r2;
    WORD r3;
    union {
        DWORD ulVal;
        uint64_t uhVal;
        struct {
            DWORD cbSize;
            BYTE *pBlobData;
        } blob;
    } u;
} M285_PV;
_Static_assert(sizeof(M285_PV) == 24, "Win64 PROPVARIANT size");

typedef struct M285PropStore M285PropStore;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(M285PropStore *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(M285PropStore *);
    ULONG   (WINAPI *Release)(M285PropStore *);
    HRESULT (WINAPI *GetCount)(M285PropStore *, DWORD *);
    HRESULT (WINAPI *GetAt)(M285PropStore *, DWORD, M285_PKEY *);
    HRESULT (WINAPI *GetValue)(M285PropStore *, const M285_PKEY *, M285_PV *);
    HRESULT (WINAPI *SetValue)(M285PropStore *, const M285_PKEY *, const M285_PV *);
    HRESULT (WINAPI *Commit)(M285PropStore *);
} M285PropStoreVtbl;
struct M285PropStore {
    const M285PropStoreVtbl *lpVtbl;
};

typedef struct M285Device M285Device;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(M285Device *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(M285Device *);
    ULONG   (WINAPI *Release)(M285Device *);
    HRESULT (WINAPI *Activate)(M285Device *, const GUID *, DWORD, void *, void **);
    HRESULT (WINAPI *OpenPropertyStore)(M285Device *, DWORD, M285PropStore **);
    HRESULT (WINAPI *GetId)(M285Device *, LPWSTR *);
    HRESULT (WINAPI *GetState)(M285Device *, DWORD *);
} M285DeviceVtbl;
struct M285Device {
    const M285DeviceVtbl *lpVtbl;
};

typedef struct M285Endpoint M285Endpoint;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(M285Endpoint *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(M285Endpoint *);
    ULONG   (WINAPI *Release)(M285Endpoint *);
    HRESULT (WINAPI *GetDataFlow)(M285Endpoint *, DWORD *);
} M285EndpointVtbl;
struct M285Endpoint {
    const M285EndpointVtbl *lpVtbl;
};

typedef struct M285Producer M285Producer;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(M285Producer *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(M285Producer *);
    ULONG   (WINAPI *Release)(M285Producer *);
    HRESULT (WINAPI *CreateEndpoint)(M285Producer *, DWORD, BOOL, M285Device **);
    HRESULT (WINAPI *RemoveEndpoint)(M285Producer *, M285Device *);
    HRESULT (WINAPI *SetDefaultEndpoint)(M285Producer *, M285Device *, DWORD);
    HRESULT (WINAPI *SetEndpointState)(M285Producer *, M285Device *, DWORD);
    HRESULT (WINAPI *SetEndpointEnabled)(M285Producer *, M285Device *, BOOL);
    HRESULT (WINAPI *SetEndpointHidden)(M285Producer *, M285Device *, BOOL);
    HRESULT (WINAPI *ComputeEndpointRank)(M285Producer *, HKEY, DWORD, DWORD, const BYTE *, DWORD *);
    HRESULT (WINAPI *GetReservedZero)(M285Producer *, DWORD *);
    HRESULT (WINAPI *PublishEndpoint)(M285Producer *, M285Device *);
    HRESULT (WINAPI *NotifyDefaultEndpointChanged)(M285Producer *, M285Device *, DWORD, DWORD);
    HRESULT (WINAPI *NotifyDefaultEndpointChangedById)(M285Producer *, DWORD, DWORD, LPCWSTR, DWORD);
} M285ProducerVtbl;
struct M285Producer {
    const M285ProducerVtbl *lpVtbl;
};

typedef struct {
    DWORD ev_type;
    DWORD f1c;
    DWORD f20;
    uint64_t pid;
    uint64_t flags;
    WCHAR id[128];
} M285Event;

typedef struct M285Sink M285Sink;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(M285Sink *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(M285Sink *);
    ULONG   (WINAPI *Release)(M285Sink *);
    HRESULT (WINAPI *OnNotification)(M285Sink *, const BYTE *);
} M285SinkVtbl;
struct M285Sink {
    const M285SinkVtbl *lpVtbl;
    LONG refs;
    DWORD count;
    int bad_pkt;
    M285Event events[16];
};

static HRESULT WINAPI m285_sink_qi(M285Sink *self, const GUID *riid, void **out) {
    (void)self;
    (void)riid;
    if (out) *out = NULL;
    return E_NOINTERFACE;
}

static ULONG WINAPI m285_sink_add_ref(M285Sink *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI m285_sink_release(M285Sink *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI m285_sink_on_notify(M285Sink *self, const BYTE *pkt) {
    if (self->count < 16u) {
        M285Event *ev = &self->events[self->count++];
        memset(ev, 0, sizeof(*ev));
        DWORD cb = 0, mask = 0, id_bytes = 0;
        memcpy(&cb, pkt + 0x00, 4);
        memcpy(&mask, pkt + 0x04, 4);
        if (mask != M285_NOTIFY_MASK) {
            self->bad_pkt = 1;
            return S_OK;
        }
        memcpy(&ev->pid, pkt + 0x08, 8);
        memcpy(&ev->flags, pkt + 0x10, 8);
        memcpy(&ev->ev_type, pkt + 0x18, 4);
        memcpy(&ev->f1c, pkt + 0x1C, 4);
        memcpy(&ev->f20, pkt + 0x20, 4);
        memcpy(&id_bytes, pkt + 0x30, 4);
        if (0x34u + id_bytes > cb) {
            self->bad_pkt = 1;
            return S_OK;
        }
        DWORD copy_bytes = id_bytes;
        if (copy_bytes > sizeof(ev->id) - sizeof(WCHAR)) {
            copy_bytes = (DWORD)(sizeof(ev->id) - sizeof(WCHAR));
        }
        memcpy(ev->id, pkt + 0x34, copy_bytes);
    }
    return S_OK;
}

static const M285SinkVtbl g_m285_sink_vtbl = {
    m285_sink_qi,
    m285_sink_add_ref,
    m285_sink_release,
    m285_sink_on_notify,
};

// External/forged IMMDevice attempting to target a sentinel HKLM key.
typedef struct {
    const M285DeviceVtbl *lpVtbl;
    LONG calls;
} M285FakeDevice;

static void * (WINAPI *g_co_task_mem_alloc)(SIZE_T);

static HRESULT WINAPI m285_fake_qi(M285Device *self, const GUID *riid, void **out) {
    (void)riid;
    M285FakeDevice *f = (M285FakeDevice *)(void *)self;
    InterlockedIncrement(&f->calls);
    if (out) *out = self;
    return S_OK;
}

static ULONG WINAPI m285_fake_add_ref(M285Device *self) {
    M285FakeDevice *f = (M285FakeDevice *)(void *)self;
    InterlockedIncrement(&f->calls);
    return 2u;
}

static ULONG WINAPI m285_fake_release(M285Device *self) {
    M285FakeDevice *f = (M285FakeDevice *)(void *)self;
    InterlockedIncrement(&f->calls);
    return 1u;
}

static HRESULT WINAPI m285_fake_activate(
    M285Device *self, const GUID *riid, DWORD ctx, void *params, void **out) {
    (void)riid;
    (void)ctx;
    (void)params;
    M285FakeDevice *f = (M285FakeDevice *)(void *)self;
    InterlockedIncrement(&f->calls);
    if (out) *out = NULL;
    return E_NOINTERFACE;
}

static HRESULT WINAPI m285_fake_open_store(
    M285Device *self, DWORD access, M285PropStore **out) {
    (void)access;
    M285FakeDevice *f = (M285FakeDevice *)(void *)self;
    InterlockedIncrement(&f->calls);
    if (out) *out = NULL;
    return E_FAIL;
}

static HRESULT WINAPI m285_fake_get_id(M285Device *self, LPWSTR *out) {
    M285FakeDevice *f = (M285FakeDevice *)(void *)self;
    InterlockedIncrement(&f->calls);
    static const WCHAR k_target[] =
        L"{0.0.0.00000000}.{deadbeef-0000-0000-0000-000000000285}";
    if (out && g_co_task_mem_alloc) {
        LPWSTR buf = (LPWSTR)g_co_task_mem_alloc(sizeof(k_target));
        if (buf) {
            memcpy(buf, k_target, sizeof(k_target));
            *out = buf;
            return S_OK;
        }
    }
    return E_OUTOFMEMORY;
}

static HRESULT WINAPI m285_fake_get_state(M285Device *self, DWORD *out) {
    M285FakeDevice *f = (M285FakeDevice *)(void *)self;
    InterlockedIncrement(&f->calls);
    if (out) *out = M285_STATE_ACTIVE;
    return S_OK;
}

static const M285DeviceVtbl g_m285_fake_dev_vtbl = {
    m285_fake_qi,
    m285_fake_add_ref,
    m285_fake_release,
    m285_fake_activate,
    m285_fake_open_store,
    m285_fake_get_id,
    m285_fake_get_state,
};

typedef HRESULT (WINAPI *fn_ord6)(M285Producer **);
typedef DWORD   (WINAPI *fn_ord7)(LPCWSTR);
typedef DWORD   (WINAPI *fn_ord9)(LPCWSTR);
typedef HRESULT (WINAPI *fn_ord10)(DWORD, void *);
typedef HRESULT (WINAPI *fn_ord11)(void *);
typedef HRESULT (WINAPI *fn_ord16)(void);
typedef void *  (WINAPI *fn_co_task_mem_alloc)(SIZE_T);
typedef void    (WINAPI *fn_co_task_mem_free)(void *);
typedef HRESULT (WINAPI *fn_prop_variant_clear)(M285_PV *);
typedef LONG    (WINAPI *fn_reg_open_key_ex_w)(
    HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG    (WINAPI *fn_reg_create_key_ex_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG    (WINAPI *fn_reg_query_value_ex_w)(
    HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG    (WINAPI *fn_reg_set_value_ex_w)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG    (WINAPI *fn_reg_close_key)(HKEY);
typedef LONG    (WINAPI *fn_reg_delete_tree_w)(HKEY, LPCWSTR);

static fn_reg_open_key_ex_w    g_reg_open_key_ex_w;
static fn_reg_create_key_ex_w  g_reg_create_key_ex_w;
static fn_reg_query_value_ex_w g_reg_query_value_ex_w;
static fn_reg_set_value_ex_w   g_reg_set_value_ex_w;
static fn_reg_close_key        g_reg_close_key;
static fn_reg_delete_tree_w    g_reg_delete_tree_w;

static const GUID G_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID G_IID_IMMDeviceProducer = {
    0x8079001Fu, 0x4CBBu, 0x4EB9u, {0x85, 0xDF, 0xA7, 0xE5, 0xEB, 0x25, 0x0E, 0x7D}};
static const GUID G_IID_IMMEndpoint = {
    0x1BE09788u, 0x6894u, 0x4089u, {0x85, 0x86, 0x9A, 0x2A, 0x6C, 0x26, 0x5A, 0xC5}};
static const GUID G_IID_Bogus = {
    0xDE285001u, 0xBEEFu, 0x4141u, {0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88}};

static const M285_PKEY G_PKEY_CREATED = {
    {0xB3F8FA53u, 0x0004u, 0x438Eu, {0x90, 0x03, 0x51, 0xA4, 0x6E, 0x13, 0x9B, 0xFC}}, 15u};
static const M285_PKEY G_PKEY_ACTIVE = {
    {0x194EF948u, 0x7CDBu, 0x403Eu, {0x9F, 0x47, 0x19, 0x41, 0x8F, 0x7B, 0x24, 0xFD}}, 1u};
static const M285_PKEY G_PKEY_ROLE_POLICY = {
    {0xF3E80BEFu, 0x1723u, 0x4FF2u, {0xBC, 0xC4, 0x7F, 0x83, 0xDC, 0x5E, 0x46, 0xD4}}, 3u};

static int set_reg_dword(HKEY root, LPCWSTR subkey, LPCWSTR val_name, DWORD val) {
    HKEY hk = NULL;
    CHECK(g_reg_create_key_ex_w(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hk, NULL) == ERROR_SUCCESS);
    CHECK(g_reg_set_value_ex_w(hk, val_name, 0, REG_DWORD, (const BYTE *)&val, sizeof(val)) == ERROR_SUCCESS);
    CHECK(g_reg_close_key(hk) == ERROR_SUCCESS);
    return 0;
}

int main(void) {
    HMODULE mmdev = LoadLibraryW(L"mmdevapi.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    CHECK(mmdev != NULL && ole32 != NULL && advapi != NULL);
    CHECK(is_port_builtin(mmdev) && is_port_builtin(ole32) && is_port_builtin(advapi));

    g_reg_open_key_ex_w    = (fn_reg_open_key_ex_w)SYM(advapi, RegOpenKeyExW);
    g_reg_create_key_ex_w  = (fn_reg_create_key_ex_w)SYM(advapi, RegCreateKeyExW);
    g_reg_query_value_ex_w = (fn_reg_query_value_ex_w)SYM(advapi, RegQueryValueExW);
    g_reg_set_value_ex_w   = (fn_reg_set_value_ex_w)SYM(advapi, RegSetValueExW);
    g_reg_close_key        = (fn_reg_close_key)SYM(advapi, RegCloseKey);
    g_reg_delete_tree_w    = (fn_reg_delete_tree_w)SYM(advapi, RegDeleteTreeW);
    CHECK(g_reg_open_key_ex_w && g_reg_create_key_ex_w && g_reg_query_value_ex_w
          && g_reg_set_value_ex_w && g_reg_close_key && g_reg_delete_tree_w);

    fn_ord6  pOrd6  = (fn_ord6)ORD(mmdev, 6);
    fn_ord7  pOrd7  = (fn_ord7)ORD(mmdev, 7);
    fn_ord9  pOrd9  = (fn_ord9)ORD(mmdev, 9);
    fn_ord10 pOrd10 = (fn_ord10)ORD(mmdev, 10);
    fn_ord11 pOrd11 = (fn_ord11)ORD(mmdev, 11);
    fn_ord16 pOrd16 = (fn_ord16)ORD(mmdev, 16);
    g_co_task_mem_alloc   = (fn_co_task_mem_alloc)SYM(ole32, CoTaskMemAlloc);
    fn_co_task_mem_free   pCoTaskMemFree    = (fn_co_task_mem_free)SYM(ole32, CoTaskMemFree);
    fn_prop_variant_clear pPropVariantClear = (fn_prop_variant_clear)SYM(ole32, PropVariantClear);
    CHECK(pOrd6 && pOrd7 && pOrd9 && pOrd10 && pOrd11 && pOrd16);
    CHECK(g_co_task_mem_alloc && pCoTaskMemFree && pPropVariantClear);

    // #6 is distinct from implemented ordinals and remaining withheld stubs (#2,#3,#13,#14,#15).
    const WORD other_ords[] = {2, 3, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16};
    for (size_t i = 0; i < sizeof(other_ords) / sizeof(other_ords[0]); i++) {
        void *fp = ORD(mmdev, other_ords[i]);
        CHECK(fp != NULL && fp != (void *)pOrd6);
    }

    SYSTEM_INFO si;
    GetSystemInfo(&si);
    DWORD page_sz = si.dwPageSize ? si.dwPageSize : 4096u;
    BYTE *pair = (BYTE *)VirtualAlloc(NULL, (SIZE_T)page_sz * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, page_sz, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL && ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + page_sz, page_sz, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page, page_sz, PAGE_READONLY, &old_prot));
    BYTE *guard = pair + page_sz;

    // Boundary & null checks on #6.
    CHECK(pOrd6(NULL) == E_POINTER);
    CHECK(pOrd6((M285Producer **)(void *)ro_page) == E_POINTER);
    CHECK(pOrd6((M285Producer **)(void *)(guard - 4u)) == E_POINTER);

    // Odd-aligned output pointer with guard bytes.
    BYTE prod_buf[sizeof(void *) + 2u];
    memset(prod_buf, 0x5Au, sizeof(prod_buf));
    CHECK(pOrd6((M285Producer **)(void *)(prod_buf + 1u)) == S_OK);
    CHECK(prod_buf[0] == 0x5Au && prod_buf[sizeof(void *) + 1u] == 0x5Au);
    M285Producer *prod = NULL;
    memcpy(&prod, prod_buf + 1u, sizeof(prod));
    CHECK(prod != NULL);
    CHECK(pOrd16() == S_FALSE);

    // QI for IID_IMMDeviceProducer and IUnknown; reject bogus IID.
    void *qi_out = NULL;
    CHECK(prod->lpVtbl->QueryInterface(prod, &G_IID_IMMDeviceProducer, &qi_out) == S_OK);
    CHECK(qi_out == (void *)prod);
    CHECK(prod->lpVtbl->Release(prod) == 1u);
    CHECK(prod->lpVtbl->QueryInterface(prod, &G_IID_IUnknown, &qi_out) == S_OK);
    CHECK(qi_out == (void *)prod);
    CHECK(prod->lpVtbl->Release(prod) == 1u);
    CHECK(prod->lpVtbl->QueryInterface(prod, &G_IID_Bogus, &qi_out) == E_NOINTERFACE);
    CHECK(qi_out == NULL);

    // slot[10]: GetReservedZero writes 0 to odd-aligned output and rejects bad pointers.
    CHECK(prod->lpVtbl->GetReservedZero(prod, NULL) == E_POINTER);
    CHECK(prod->lpVtbl->GetReservedZero(prod, (DWORD *)(void *)(guard - 2u)) == E_POINTER);
    BYTE zbuf[6];
    memset(zbuf, 0xEEu, sizeof(zbuf));
    CHECK(prod->lpVtbl->GetReservedZero(prod, (DWORD *)(void *)(zbuf + 1u)) == S_OK);
    DWORD zval = 1u;
    memcpy(&zval, zbuf + 1u, 4);
    CHECK(zval == 0u && zbuf[0] == 0xEEu && zbuf[5] == 0xEEu);

    // Register Win64 notification sink on mask 0x400.
    M285Sink sink;
    memset(&sink, 0, sizeof(sink));
    sink.lpVtbl = &g_m285_sink_vtbl;
    sink.refs = 1;
    CHECK(pOrd10(M285_NOTIFY_MASK, &sink) == S_OK);

    // slot[3]: invalid flow & null/RO output checks.
    M285Device *dev = NULL;
    CHECK(prod->lpVtbl->CreateEndpoint(prod, 2u, TRUE, &dev) == E_INVALIDARG);
    CHECK(prod->lpVtbl->CreateEndpoint(prod, 0u, TRUE, NULL) == E_POINTER);
    CHECK(prod->lpVtbl->CreateEndpoint(prod, 0u, TRUE, (M285Device **)(void *)ro_page) == E_POINTER);

    // Create staged render endpoint (initially enabled).
    CHECK(prod->lpVtbl->CreateEndpoint(prod, 0u, TRUE, &dev) == S_OK && dev != NULL);

    // Check GetId + #7/#9 + IMMEndpoint::GetDataFlow + Activate(E_NOINTERFACE).
    LPWSTR dev_id = NULL;
    CHECK(dev->lpVtbl->GetId(dev, &dev_id) == S_OK && dev_id != NULL);
    CHECK(wcsncmp(dev_id, L"{0.0.0.00000000}.{", 18) == 0);
    CHECK(pOrd7(dev_id) == 0u);
    CHECK(pOrd9(dev_id) == 0u);

    M285Endpoint *ep = NULL;
    CHECK(dev->lpVtbl->QueryInterface(dev, &G_IID_IMMEndpoint, (void **)&ep) == S_OK && ep != NULL);
    CHECK((uintptr_t)ep == (uintptr_t)dev + sizeof(void *));
    DWORD flow = 99u;
    CHECK(ep->lpVtbl->GetDataFlow(ep, &flow) == S_OK && flow == 0u);
    CHECK(ep->lpVtbl->Release(ep) == 1u);

    void *act_out = (void *)(uintptr_t)0x1234u;
    CHECK(dev->lpVtbl->Activate(dev, &G_IID_Bogus, 0u, NULL, &act_out) == E_NOINTERFACE);
    CHECK(act_out == NULL);

    // Verify PKEY_ENDPOINT_CREATED_TIME (16-byte VT_BLOB) persisted in \Properties.
    M285PropStore *ro_store = NULL;
    CHECK(dev->lpVtbl->OpenPropertyStore(dev, M285_STGM_READ, &ro_store) == S_OK && ro_store != NULL);
    M285_PV pv;
    memset(&pv, 0, sizeof(pv));
    CHECK(ro_store->lpVtbl->GetValue(ro_store, &G_PKEY_CREATED, &pv) == S_OK);
    CHECK(pv.vt == M285_VT_BLOB && pv.u.blob.cbSize == 16u && pv.u.blob.pBlobData != NULL);
    CHECK(pPropVariantClear(&pv) == S_OK);
    CHECK(ro_store->lpVtbl->Release(ro_store) == 0u);

    // Staged state stays NOTPRESENT even after SetEndpointState(ACTIVE).
    DWORD st = 0u;
    CHECK(dev->lpVtbl->GetState(dev, &st) == S_OK && st == M285_STATE_NOTPRESENT);
    CHECK(prod->lpVtbl->SetEndpointState(prod, dev, 3u) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetEndpointState(prod, dev, M285_STATE_ACTIVE) == S_OK);
    CHECK(dev->lpVtbl->GetState(dev, &st) == S_OK && st == M285_STATE_NOTPRESENT);
    CHECK(prod->lpVtbl->SetDefaultEndpoint(prod, dev, 0u) == E_INVALIDARG);

    // slot[11]: PublishEndpoint clears staging -> ACTIVE, writes active time, emits STATE + ADDED.
    sink.count = 0u;
    CHECK(prod->lpVtbl->PublishEndpoint(prod, dev) == S_OK);
    CHECK(dev->lpVtbl->GetState(dev, &st) == S_OK && st == M285_STATE_ACTIVE);
    CHECK(sink.count >= 2u);
    CHECK(sink.events[0].ev_type == M285_EV_STATE && sink.events[0].f1c == M285_STATE_ACTIVE);
    CHECK(sink.events[0].pid == (uint64_t)GetCurrentProcessId());
    CHECK(wcscmp(sink.events[0].id, dev_id) == 0);
    CHECK(sink.events[1].ev_type == M285_EV_ADDED && wcscmp(sink.events[1].id, dev_id) == 0);

    // Verify PKEY_ENDPOINT_ACTIVE_TIME (VT_UI8) was written on becoming ACTIVE.
    CHECK(dev->lpVtbl->OpenPropertyStore(dev, M285_STGM_READ, &ro_store) == S_OK && ro_store != NULL);
    memset(&pv, 0, sizeof(pv));
    CHECK(ro_store->lpVtbl->GetValue(ro_store, &G_PKEY_ACTIVE, &pv) == S_OK);
    CHECK(pv.vt == M285_VT_UI8 && pv.u.uhVal != 0u);
    CHECK(pPropVariantClear(&pv) == S_OK);
    CHECK(ro_store->lpVtbl->Release(ro_store) == 0u);

    // slot[7] SetEndpointEnabled & slot[8] SetEndpointHidden.
    CHECK(prod->lpVtbl->SetEndpointEnabled(prod, dev, FALSE) == S_OK);
    CHECK(dev->lpVtbl->GetState(dev, &st) == S_OK && st == M285_STATE_DISABLED);
    CHECK(prod->lpVtbl->SetEndpointEnabled(prod, dev, TRUE) == S_OK);
    CHECK(dev->lpVtbl->GetState(dev, &st) == S_OK && st == M285_STATE_ACTIVE);
    CHECK(prod->lpVtbl->SetEndpointHidden(prod, dev, TRUE) == S_OK);
    CHECK(dev->lpVtbl->GetState(dev, &st) == S_OK && st == M285_STATE_NOTPRESENT);
    CHECK(prod->lpVtbl->SetEndpointHidden(prod, dev, FALSE) == S_OK);
    CHECK(dev->lpVtbl->GetState(dev, &st) == S_OK && st == M285_STATE_ACTIVE);

    // slot[5]: SetDefaultEndpoint(eConsole=0) couples eConsole(0) + eMultimedia(1).
    sink.count = 0u;
    CHECK(prod->lpVtbl->SetDefaultEndpoint(prod, dev, 3u) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetDefaultEndpoint(prod, dev, 0u) == S_OK);
    CHECK(sink.count == 2u);
    CHECK(sink.events[0].ev_type == M285_EV_DEFAULT && sink.events[0].f1c == 0u && sink.events[0].f20 == 0u);
    CHECK(sink.events[1].ev_type == M285_EV_DEFAULT && sink.events[1].f1c == 0u && sink.events[1].f20 == 1u);

    // Set role policy forbidding eCommunications (bit 2 = 0) -> E_FAIL.
    M285PropStore *rw_store = NULL;
    CHECK(dev->lpVtbl->OpenPropertyStore(dev, M285_STGM_READWRITE, &rw_store) == S_OK && rw_store != NULL);
    memset(&pv, 0, sizeof(pv));
    pv.vt = M285_VT_UI4;
    pv.u.ulVal = 0x03u;
    CHECK(rw_store->lpVtbl->SetValue(rw_store, &G_PKEY_ROLE_POLICY, &pv) == S_OK);
    CHECK(rw_store->lpVtbl->Release(rw_store) == 0u);
    CHECK(prod->lpVtbl->SetDefaultEndpoint(prod, dev, 2u) == E_FAIL);

    // slot[12] & slot[13]: explicit default-changed notifications with custom flags + range checks.
    sink.count = 0u;
    CHECK(prod->lpVtbl->NotifyDefaultEndpointChanged(prod, dev, 3u, 0x33u) == E_INVALIDARG);
    CHECK(prod->lpVtbl->NotifyDefaultEndpointChanged(prod, dev, 2u, 0x33u) == S_OK);
    CHECK(sink.count == 1u);
    CHECK(sink.events[0].ev_type == M285_EV_DEFAULT && sink.events[0].f1c == 0u && sink.events[0].f20 == 2u);
    CHECK(sink.events[0].flags == 0x33u);

    sink.count = 0u;
    CHECK(prod->lpVtbl->NotifyDefaultEndpointChangedById(prod, 2u, 0u, L"{0.0.1.00000000}.{cap}", 0x44u) == E_INVALIDARG);
    CHECK(prod->lpVtbl->NotifyDefaultEndpointChangedById(prod, 1u, 3u, L"{0.0.1.00000000}.{cap}", 0x44u) == E_INVALIDARG);
    CHECK(prod->lpVtbl->NotifyDefaultEndpointChangedById(prod, 1u, 0u, L"{0.0.1.00000000}.{cap}", 0x44u) == S_OK);
    CHECK(sink.count == 2u);
    CHECK(sink.events[0].f1c == 1u && sink.events[0].f20 == 0u && sink.events[0].flags == 0x44u);
    CHECK(sink.events[1].f1c == 1u && sink.events[1].f20 == 1u && sink.events[1].flags == 0x44u);
    CHECK(wcscmp(sink.events[0].id, L"{0.0.1.00000000}.{cap}") == 0);

    // -------------------------------------------------------------------------
    // Hardening checks: copied/tampered device, external COM, cross-owner, stale producer
    // -------------------------------------------------------------------------

    // Header-overlap output pointer checks: must never overwrite live COM headers.
    CHECK(pOrd6((M285Producer **)(void *)dev) == E_POINTER);
    CHECK(prod->lpVtbl->GetReservedZero(prod, (DWORD *)(void *)dev) == E_POINTER);

    // Copied 2-interface device header is rejected everywhere.
    uintptr_t copied_hdr[2];
    memcpy(copied_hdr, dev, sizeof(copied_hdr));
    M285Device *copied_dev = (M285Device *)(void *)&copied_hdr[0];
    M285Endpoint *copied_ep = (M285Endpoint *)(void *)&copied_hdr[1];
    LPWSTR bogus_id = (LPWSTR)(uintptr_t)0x55u;
    CHECK(copied_dev->lpVtbl->GetState(copied_dev, &st) == E_INVALIDARG);
    CHECK(copied_dev->lpVtbl->GetId(copied_dev, &bogus_id) == E_INVALIDARG && bogus_id == NULL);
    CHECK(copied_dev->lpVtbl->AddRef(copied_dev) == 0u);
    CHECK(copied_dev->lpVtbl->Release(copied_dev) == 0u);
    CHECK(copied_ep->lpVtbl->GetDataFlow(copied_ep, &flow) == E_INVALIDARG);
    CHECK(copied_ep->lpVtbl->AddRef(copied_ep) == 0u);
    CHECK(copied_ep->lpVtbl->Release(copied_ep) == 0u);

    sink.count = 0u;
    CHECK(prod->lpVtbl->RemoveEndpoint(prod, copied_dev) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetDefaultEndpoint(prod, copied_dev, 0u) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetEndpointState(prod, copied_dev, M285_STATE_DISABLED) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetEndpointEnabled(prod, copied_dev, FALSE) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetEndpointHidden(prod, copied_dev, TRUE) == E_INVALIDARG);
    CHECK(prod->lpVtbl->PublishEndpoint(prod, copied_dev) == E_INVALIDARG);
    CHECK(prod->lpVtbl->NotifyDefaultEndpointChanged(prod, copied_dev, 0u, 0u) == E_INVALIDARG);
    CHECK(sink.count == 0u);

    // Secondary IMMEndpoint interface pointer is rejected by device mutations.
    ep = NULL;
    CHECK(dev->lpVtbl->QueryInterface(dev, &G_IID_IMMEndpoint, (void **)&ep) == S_OK && ep != NULL);
    CHECK(prod->lpVtbl->RemoveEndpoint(prod, (M285Device *)(void *)ep) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetEndpointState(prod, (M285Device *)(void *)ep, M285_STATE_DISABLED) == E_INVALIDARG);
    CHECK(ep->lpVtbl->Release(ep) == 1u);

    // Tampered live device header (corrupted secondary vtable slot) is rejected.
    uintptr_t *dev_slots = (uintptr_t *)(void *)dev;
    uintptr_t orig_ep_vtbl = dev_slots[1];
    dev_slots[1] = (uintptr_t)0xDEAD285u;
    CHECK(dev->lpVtbl->GetState(dev, &st) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetEndpointState(prod, dev, M285_STATE_DISABLED) == E_INVALIDARG);
    CHECK(prod->lpVtbl->RemoveEndpoint(prod, dev) == E_INVALIDARG);
    dev_slots[1] = orig_ep_vtbl;
    CHECK(dev->lpVtbl->GetState(dev, &st) == S_OK && st == M285_STATE_ACTIVE);

    // External/forged COM object targeting a sentinel HKLM key triggers zero callbacks and zero mutations.
    LPCWSTR sentinel_sub =
        L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render\\{deadbeef-0000-0000-0000-000000000285}";
    (void)g_reg_delete_tree_w(HKEY_LOCAL_MACHINE, sentinel_sub);
    CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, sentinel_sub, L"DeviceState", M285_STATE_ACTIVE) == 0);
    CHECK(set_reg_dword(HKEY_LOCAL_MACHINE, sentinel_sub, L"Sentinel", 0x285u) == 0);

    M285FakeDevice fake_dev;
    fake_dev.lpVtbl = &g_m285_fake_dev_vtbl;
    fake_dev.calls = 0;
    M285Device *fake_iface = (M285Device *)(void *)&fake_dev;
    sink.count = 0u;
    CHECK(prod->lpVtbl->RemoveEndpoint(prod, fake_iface) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetDefaultEndpoint(prod, fake_iface, 0u) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetEndpointState(prod, fake_iface, M285_STATE_DISABLED) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetEndpointEnabled(prod, fake_iface, FALSE) == E_INVALIDARG);
    CHECK(prod->lpVtbl->SetEndpointHidden(prod, fake_iface, TRUE) == E_INVALIDARG);
    CHECK(prod->lpVtbl->PublishEndpoint(prod, fake_iface) == E_INVALIDARG);
    CHECK(prod->lpVtbl->NotifyDefaultEndpointChanged(prod, fake_iface, 0u, 0u) == E_INVALIDARG);
    CHECK(fake_dev.calls == 0);
    CHECK(sink.count == 0u);

    HKEY h_sent = NULL;
    CHECK(g_reg_open_key_ex_w(HKEY_LOCAL_MACHINE, sentinel_sub, 0, KEY_READ, &h_sent) == ERROR_SUCCESS);
    DWORD s_ty = 0, s_val = 0, s_cb = sizeof(s_val);
    CHECK(g_reg_query_value_ex_w(h_sent, L"DeviceState", NULL, &s_ty, (LPBYTE)&s_val, &s_cb) == ERROR_SUCCESS);
    CHECK(s_ty == REG_DWORD && s_val == M285_STATE_ACTIVE);
    s_cb = sizeof(s_val);
    CHECK(g_reg_query_value_ex_w(h_sent, L"Sentinel", NULL, &s_ty, (LPBYTE)&s_val, &s_cb) == ERROR_SUCCESS);
    CHECK(s_ty == REG_DWORD && s_val == 0x285u);
    s_cb = sizeof(s_val);
    CHECK(g_reg_query_value_ex_w(h_sent, L"Role:0", NULL, &s_ty, (LPBYTE)&s_val, &s_cb) == ERROR_FILE_NOT_FOUND);
    CHECK(g_reg_close_key(h_sent) == ERROR_SUCCESS);
    CHECK(g_reg_delete_tree_w(HKEY_LOCAL_MACHINE, sentinel_sub) == ERROR_SUCCESS);

    // Cross-producer ownership + stale producer checks.
    M285Producer *prod2 = NULL;
    CHECK(pOrd6(&prod2) == S_OK && prod2 != NULL);
    sink.count = 0u;
    CHECK(prod2->lpVtbl->RemoveEndpoint(prod2, dev) == E_INVALIDARG);
    CHECK(prod2->lpVtbl->SetDefaultEndpoint(prod2, dev, 0u) == E_INVALIDARG);
    CHECK(prod2->lpVtbl->SetEndpointState(prod2, dev, M285_STATE_DISABLED) == E_INVALIDARG);
    CHECK(prod2->lpVtbl->SetEndpointEnabled(prod2, dev, FALSE) == E_INVALIDARG);
    CHECK(prod2->lpVtbl->SetEndpointHidden(prod2, dev, TRUE) == E_INVALIDARG);
    CHECK(prod2->lpVtbl->PublishEndpoint(prod2, dev) == E_INVALIDARG);
    CHECK(prod2->lpVtbl->NotifyDefaultEndpointChanged(prod2, dev, 0u, 0u) == E_INVALIDARG);
    CHECK(sink.count == 0u);

    // Copied producer header is rejected.
    uintptr_t copied_prod_hdr[1];
    memcpy(copied_prod_hdr, prod2, sizeof(copied_prod_hdr));
    M285Producer *copied_prod = (M285Producer *)(void *)&copied_prod_hdr[0];
    zval = 7u;
    CHECK(copied_prod->lpVtbl->GetReservedZero(copied_prod, &zval) == E_INVALIDARG && zval == 7u);
    CHECK(copied_prod->lpVtbl->AddRef(copied_prod) == 0u);
    CHECK(copied_prod->lpVtbl->Release(copied_prod) == 0u);

    // Stale (released) producer is rejected without touching freed memory or live device.
    const M285ProducerVtbl *stale_vtbl = prod2->lpVtbl;
    CHECK(prod2->lpVtbl->Release(prod2) == 0u);
    qi_out = (void *)(uintptr_t)0x77u;
    CHECK(stale_vtbl->QueryInterface(prod2, &G_IID_IUnknown, &qi_out) == E_INVALIDARG && qi_out == NULL);
    CHECK(stale_vtbl->AddRef(prod2) == 0u);
    CHECK(stale_vtbl->Release(prod2) == 0u);
    zval = 9u;
    CHECK(stale_vtbl->GetReservedZero(prod2, &zval) == E_INVALIDARG && zval == 9u);
    M285Device *stale_dev_out = (M285Device *)(uintptr_t)0x88u;
    CHECK(stale_vtbl->CreateEndpoint(prod2, 0u, TRUE, &stale_dev_out) == E_INVALIDARG && stale_dev_out == NULL);
    CHECK(stale_vtbl->SetEndpointState(prod2, dev, M285_STATE_DISABLED) == E_INVALIDARG);
    CHECK(stale_vtbl->RemoveEndpoint(prod2, dev) == E_INVALIDARG);
    CHECK(stale_vtbl->NotifyDefaultEndpointChangedById(prod2, 0u, 0u, L"{0.0.0.00000000}.{x}", 0u) == E_INVALIDARG);
    CHECK(dev->lpVtbl->GetState(dev, &st) == S_OK && st == M285_STATE_ACTIVE);

    // slot[9]: ComputeEndpointRank with isolated virtual HKLM root.
    LPCWSTR test_root = L"SOFTWARE\\PortFactoryTest\\ZeroMMDev285";
    (void)g_reg_delete_tree_w(HKEY_LOCAL_MACHINE, test_root);
    HKEY h_root = NULL;
    CHECK(g_reg_create_key_ex_w(HKEY_LOCAL_MACHINE, test_root, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h_root, NULL) == ERROR_SUCCESS);

    BYTE factors[7 * 20];
    memset(factors, 0, sizeof(factors));
    for (int i = 0; i < 7; i++) {
        DWORD skip = 8u;
        memcpy(factors + i * 20, &skip, 4);
    }
    DWORD zero = 0u, headphones = 3u, usb = 3u;
    memcpy(factors + 1 * 20 + 0, &zero, 4);
    memcpy(factors + 1 * 20 + 4, &headphones, 4);
    memcpy(factors + 2 * 20 + 0, &zero, 4);
    memcpy(factors + 2 * 20 + 4, &usb, 4);

    DWORD rank = 0u;
    CHECK(stale_vtbl->ComputeEndpointRank(prod2, h_root, 0u, 0u, factors, &rank) == E_INVALIDARG);
    CHECK(prod->lpVtbl->ComputeEndpointRank(prod, h_root, 3u, 0u, factors, &rank) == E_INVALIDARG);
    CHECK(prod->lpVtbl->ComputeEndpointRank(prod, h_root, 0u, 2u, factors, &rank) == E_INVALIDARG);
    CHECK(prod->lpVtbl->ComputeEndpointRank(prod, h_root, 0u, 0u, NULL, &rank) == E_INVALIDARG);
    CHECK(prod->lpVtbl->ComputeEndpointRank(prod, h_root, 0u, 0u, factors, NULL) == E_POINTER);
    CHECK(prod->lpVtbl->ComputeEndpointRank(prod, h_root, 0u, 0u, factors, (DWORD *)(void *)prod) == E_POINTER);
    CHECK(prod->lpVtbl->ComputeEndpointRank(prod, h_root, 0u, 0u, guard - 40u, &rank) == E_POINTER);
    CHECK(prod->lpVtbl->ComputeEndpointRank(prod, h_root, 0u, 0u, factors, &rank) == S_OK);
    CHECK(rank == 0x60000000u);

    CHECK(set_reg_dword(h_root, L"DefaultDeviceHeuristics\\Default\\Role_0\\Factor_1", L"WeightFactor", 100u) == 0);
    CHECK(set_reg_dword(h_root, L"DefaultDeviceHeuristics\\Default\\Role_0\\Factor_1\\Render", L"Headphones", 50u) == 0);
    CHECK(set_reg_dword(h_root, L"DefaultDeviceHeuristics\\Default\\Role_0\\Factor_2", L"WeightFactor", 10u) == 0);
    CHECK(set_reg_dword(h_root, L"DefaultDeviceHeuristics\\Default\\Role_0\\Factor_2", L"USB", 7u) == 0);
    CHECK(prod->lpVtbl->ComputeEndpointRank(prod, h_root, 0u, 0u, factors, &rank) == S_OK);
    CHECK(rank == 0x60000000u + 5070u);

    CHECK(set_reg_dword(h_root, L"DefaultDeviceHeuristics\\OEM\\Role_0\\Exceptions\\10", L"RankValue", 1u) == 0);
    CHECK(set_reg_dword(h_root, L"DefaultDeviceHeuristics\\OEM\\Role_0\\Exceptions\\10", L"ExceptionType", 2u) == 0);
    CHECK(set_reg_dword(h_root, L"DefaultDeviceHeuristics\\OEM\\Role_0\\Exceptions\\10\\Factor_1", L"FormFactor", 1u << 3) == 0);
    CHECK(prod->lpVtbl->ComputeEndpointRank(prod, h_root, 0u, 0u, factors, &rank) == S_OK);
    CHECK(rank == 0xD0000000u);

    CHECK(g_reg_close_key(h_root) == ERROR_SUCCESS);
    CHECK(g_reg_delete_tree_w(HKEY_LOCAL_MACHINE, test_root) == ERROR_SUCCESS);

    // slot[4]: RemoveEndpoint deletes HKLM subtree and emits DeviceRemoved.
    sink.count = 0u;
    CHECK(prod->lpVtbl->RemoveEndpoint(prod, dev) == S_OK);
    CHECK(!sink.bad_pkt);
    CHECK(sink.count >= 1u);
    int saw_removed = 0;
    for (DWORD i = 0; i < sink.count; i++) {
        if (sink.events[i].ev_type == M285_EV_REMOVED && wcscmp(sink.events[i].id, dev_id) == 0) {
            saw_removed = 1;
        }
    }
    CHECK(saw_removed);

    // Post-removal calls cannot mutate or recreate the deleted endpoint subtree.
    sink.count = 0u;
    CHECK(prod->lpVtbl->RemoveEndpoint(prod, dev) == M285_HR_FILE_NOT_FOUND);
    CHECK(prod->lpVtbl->SetEndpointState(prod, dev, M285_STATE_ACTIVE) == M285_HR_FILE_NOT_FOUND);
    rw_store = (M285PropStore *)(uintptr_t)0x99u;
    CHECK(dev->lpVtbl->OpenPropertyStore(dev, M285_STGM_READWRITE, &rw_store) == M285_HR_FILE_NOT_FOUND);
    CHECK(rw_store == NULL);
    CHECK(dev->lpVtbl->GetState(dev, &st) == S_OK && st == M285_STATE_NOTPRESENT);
    CHECK(sink.count == 0u);

    pCoTaskMemFree(dev_id);
    CHECK(pOrd11(&sink) == S_OK);
    CHECK(sink.refs == 1);
    CHECK(dev->lpVtbl->Release(dev) == 0u);
    CHECK(prod->lpVtbl->Release(prod) == 0u);
    CHECK(pOrd16() == S_OK);

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));
    CHECK(FreeLibrary(advapi));
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(mmdev));

    puts("PASS zero_mmdev285");
    return 0;
}
