// Dynamic Win64 guest test for retail inetcomm.dll!CreateRASTransport (ord #8, RVA 0x28250)
// and nonaggregating CLSID_IRASTransport ({fd853ce9-7f86-11d0-8252-00c04fd85ab4}).
//
// Exercises:
// - DllGetClassObject, factory QI, IClassFactory::LockServer unload lock,
//   nonaggregating CreateInstance, and ole32 CoCreateInstance / CoGetClassObject.
// - CreateRASTransport validation, DllCanUnloadNow ref/lock accounting, and
//   IRASTransport QI (IUnknown, IInternetTransport, IRASTransport, aliased riid==ppv,
//   cross-interface rejection).
// - Disconnected 18-slot vtable contract: GetServerInfo (zeroed 0x518), GetIXPType (4),
//   IsState (pre/post InitNew), InetServerFromAccount (E_NOTIMPL), Connect (LAN/non-RAS
//   0x000CCCC0, empty RAS connectoid 0x800CCCC5, non-empty RAS uninit 0x800CCC0C vs init
//   E_NOTIMPL without reading secrets or dialing), HandsOffCallback, Disconnect,
//   DropConnection, GetStatus (E_NOTIMPL), InitNew (AddRef + replace + reentrant
//   lifetime), GetCurrentConnectoid (not connected), GetRasErrorString (genuine rasapi32,
//   invalid args, guard pages, and output-buffer/result aliasing), FillConnectoidCombo
//   (slot 15: pre-InitNew invalid HWND, NULL vs preserved optional error, empty/1/2-entry
//   FALSE reset+fill and TRUE incremental update/dedup/selection on a live Unicode
//   ComboBox), and slots 16..17.
// Strictly guest-local: no dialing, no networking, no credentials.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <ras.h>
#include <stddef.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define Z_S_OK                          ((HRESULT)0x00000000L)
#define Z_S_FALSE                       ((HRESULT)0x00000001L)
#define Z_IXP_S_RAS_NOT_NEEDED          ((HRESULT)0x000CCCC0L)
#define Z_E_NOTIMPL                     ((HRESULT)0x80004001L)
#define Z_E_NOINTERFACE                 ((HRESULT)0x80004002L)
#define Z_E_POINTER                     ((HRESULT)0x80004003L)
#define Z_CLASS_E_NOAGGREGATION         ((HRESULT)0x80040110L)
#define Z_CLASS_E_CLASSNOTAVAILABLE     ((HRESULT)0x80040111L)
#define Z_E_INVALIDARG                  ((HRESULT)0x80070057L)
#define Z_IXP_E_NOT_CONNECTED           ((HRESULT)0x800CCC05L)
#define Z_IXP_E_NOT_INIT                ((HRESULT)0x800CCC0CL)
#define Z_IXP_E_RAS_ERROR               ((HRESULT)0x800CCCC4L)
#define Z_IXP_E_RAS_INVALID_CONNECTOID  ((HRESULT)0x800CCCC5L)

#define Z_IXP_RAS                       4u
#define Z_IXP_IS_CONNECTED              0u
#define Z_IXP_IS_BUSY                   1u
#define Z_IXP_IS_READY                  2u
#define Z_IXP_IS_AUTHENTICATED          3u

#define Z_RAS_CONNECT_LAN               0u
#define Z_RAS_CONNECT_MANUAL            1u
#define Z_RAS_CONNECT_RAS               2u

#define Z_INETSERVER_SIZE               0x518u
#define Z_INETSERVER_CONNECTOID_OFF     0x400u
#define Z_INETSERVER_RASCONNTYPE_OFF    0x500u
#define Z_CONNECTOID_MIN_CCH            256u
#define Z_PAGE_STRIDE                   0x4000u

static int is_arg_or_ptr(HRESULT hr) {
    return hr == Z_E_INVALIDARG || hr == Z_E_POINTER;
}

static const GUID Z_CLSID_IRASTransport =
    { 0xfd853ce9u, 0x7f86u, 0x11d0u, { 0x82u, 0x52u, 0x00u, 0xc0u, 0x4fu, 0xd8u, 0x5au, 0xb4u } };
static const GUID Z_IID_IUnknown =
    { 0x00000000u, 0x0000u, 0x0000u, { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u } };
static const GUID Z_IID_IClassFactory =
    { 0x00000001u, 0x0000u, 0x0000u, { 0xc0u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x00u, 0x46u } };
static const GUID Z_IID_IInternetTransport =
    { 0x1f636c01u, 0x364eu, 0x11d0u, { 0x81u, 0xd3u, 0x00u, 0xc0u, 0x4fu, 0xd8u, 0x5au, 0xb4u } };
static const GUID Z_IID_IRASTransport =
    { 0x8a950001u, 0x3ccfu, 0x11d0u, { 0x81u, 0xdfu, 0x00u, 0xc0u, 0x4fu, 0xd8u, 0x5au, 0xb4u } };
static const GUID Z_IID_IIMAPTransport =
    { 0xe9e9d8a8u, 0x4eddu, 0x11d0u, { 0x87u, 0x4fu, 0x00u, 0xaau, 0x00u, 0x53u, 0x0eu, 0xe9u } };
static const GUID Z_IID_INNTPTransport =
    { 0x0df2c7e5u, 0x3435u, 0x11d0u, { 0x81u, 0xd0u, 0x00u, 0xc0u, 0x4fu, 0xd8u, 0x5au, 0xb4u } };
static const GUID Z_CLSID_UnknownBad =
    { 0x6290aaaau, 0xbbbbu, 0x4629u, { 0x86u, 0x29u, 0x01u, 0x02u, 0x03u, 0x04u, 0x05u, 0x06u } };
static const GUID Z_IID_UnknownBad =
    { 0x62901111u, 0x2222u, 0x4629u, { 0x86u, 0x29u, 0x10u, 0x20u, 0x30u, 0x40u, 0x50u, 0x60u } };

typedef struct Z_IUnknown Z_IUnknown;
typedef struct Z_IUnknownVtbl {
    HRESULT (WINAPI *QueryInterface)(Z_IUnknown *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_IUnknown *self);
    ULONG   (WINAPI *Release)(Z_IUnknown *self);
} Z_IUnknownVtbl;

struct Z_IUnknown {
    const Z_IUnknownVtbl *lpVtbl;
};

typedef struct Z_IClassFactory Z_IClassFactory;
typedef struct Z_IClassFactoryVtbl {
    HRESULT (WINAPI *QueryInterface)(Z_IClassFactory *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_IClassFactory *self);
    ULONG   (WINAPI *Release)(Z_IClassFactory *self);
    HRESULT (WINAPI *CreateInstance)(Z_IClassFactory *self, IUnknown *pUnkOuter, const GUID *riid, void **ppvObject);
    HRESULT (WINAPI *LockServer)(Z_IClassFactory *self, BOOL fLock);
} Z_IClassFactoryVtbl;

struct Z_IClassFactory {
    const Z_IClassFactoryVtbl *lpVtbl;
};

// Retail inetcomm.dll IRASTransport vtable (0xda608, 18 slots: 0..17).
typedef struct Z_IRASTransport Z_IRASTransport;
typedef struct Z_IRASTransportVtbl {
    HRESULT (WINAPI *QueryInterface)(Z_IRASTransport *self, const GUID *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(Z_IRASTransport *self);
    ULONG   (WINAPI *Release)(Z_IRASTransport *self);
    HRESULT (WINAPI *GetServerInfo)(Z_IRASTransport *self, void *pInetServer);
    DWORD   (WINAPI *GetIXPType)(Z_IRASTransport *self);
    HRESULT (WINAPI *IsState)(Z_IRASTransport *self, DWORD isstate);
    HRESULT (WINAPI *InetServerFromAccount)(Z_IRASTransport *self, void *pAccount, void *pInetServer);
    HRESULT (WINAPI *Connect)(Z_IRASTransport *self, void *pInetServer, uint8_t fAuthenticate, uint8_t fCommandLogging);
    HRESULT (WINAPI *HandsOffCallback)(Z_IRASTransport *self);
    HRESULT (WINAPI *Disconnect)(Z_IRASTransport *self);
    HRESULT (WINAPI *DropConnection)(Z_IRASTransport *self);
    HRESULT (WINAPI *GetStatus)(Z_IRASTransport *self, DWORD *pCurrentStatus);
    HRESULT (WINAPI *InitNew)(Z_IRASTransport *self, void *pCallback);
    HRESULT (WINAPI *GetCurrentConnectoid)(Z_IRASTransport *self, LPSTR pszConnectoid, ULONG cchMax);
    HRESULT (WINAPI *GetRasErrorString)(Z_IRASTransport *self, UINT uRasErrorValue, LPSTR pszErrorString, ULONG cchmax, DWORD *pdwRASResult);
    HRESULT (WINAPI *FillConnectoidCombo)(Z_IRASTransport *self, HWND hwndComboBox, uint8_t fUpdateOnly, DWORD *pdwRASResult);
    HRESULT (WINAPI *EditConnectoid)(Z_IRASTransport *self, HWND hwndParent, LPCSTR pszConnectoid, DWORD *pdwRASResult);
    HRESULT (WINAPI *CreateConnectoid)(Z_IRASTransport *self, HWND hwndParent, DWORD *pdwRASResult);
} Z_IRASTransportVtbl;

struct Z_IRASTransport {
    const Z_IRASTransportVtbl *lpVtbl;
};

_Static_assert(sizeof(Z_IClassFactoryVtbl) == 5 * sizeof(void *), "IClassFactoryVtbl slots");
_Static_assert(sizeof(Z_IRASTransportVtbl) == 18 * sizeof(void *), "IRASTransportVtbl slots");
_Static_assert(offsetof(Z_IRASTransportVtbl, GetServerInfo) == 3 * sizeof(void *), "slot 3");
_Static_assert(offsetof(Z_IRASTransportVtbl, GetIXPType) == 4 * sizeof(void *), "slot 4");
_Static_assert(offsetof(Z_IRASTransportVtbl, IsState) == 5 * sizeof(void *), "slot 5");
_Static_assert(offsetof(Z_IRASTransportVtbl, InetServerFromAccount) == 6 * sizeof(void *), "slot 6");
_Static_assert(offsetof(Z_IRASTransportVtbl, Connect) == 7 * sizeof(void *), "slot 7");
_Static_assert(offsetof(Z_IRASTransportVtbl, HandsOffCallback) == 8 * sizeof(void *), "slot 8");
_Static_assert(offsetof(Z_IRASTransportVtbl, Disconnect) == 9 * sizeof(void *), "slot 9");
_Static_assert(offsetof(Z_IRASTransportVtbl, DropConnection) == 10 * sizeof(void *), "slot 10");
_Static_assert(offsetof(Z_IRASTransportVtbl, GetStatus) == 11 * sizeof(void *), "slot 11");
_Static_assert(offsetof(Z_IRASTransportVtbl, InitNew) == 12 * sizeof(void *), "slot 12");
_Static_assert(offsetof(Z_IRASTransportVtbl, GetCurrentConnectoid) == 13 * sizeof(void *), "slot 13");
_Static_assert(offsetof(Z_IRASTransportVtbl, GetRasErrorString) == 14 * sizeof(void *), "slot 14");
_Static_assert(offsetof(Z_IRASTransportVtbl, FillConnectoidCombo) == 15 * sizeof(void *), "slot 15");
_Static_assert(offsetof(Z_IRASTransportVtbl, EditConnectoid) == 16 * sizeof(void *), "slot 16");
_Static_assert(offsetof(Z_IRASTransportVtbl, CreateConnectoid) == 17 * sizeof(void *), "slot 17");

typedef HRESULT (WINAPI *fn_CreateRASTransport)(void **);
typedef HRESULT (WINAPI *fn_DllGetClassObject)(const GUID *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_DllCanUnloadNow)(void);
typedef DWORD   (WINAPI *fn_RasGetErrorStringA)(UINT, LPSTR, DWORD);

// Guest outer IUnknown used to prove nonaggregating rejection without touching outer.
typedef struct GuestOuter {
    Z_IUnknown base;
    LONG refs;
    LONG qi_calls;
    LONG addref_calls;
    LONG release_calls;
} GuestOuter;

static HRESULT WINAPI guest_outer_qi(Z_IUnknown *self, const GUID *riid, void **ppv) {
    GuestOuter *o = (GuestOuter *)self;
    o->qi_calls++;
    if (!ppv) return Z_E_POINTER;
    *ppv = NULL;
    if (riid && memcmp(riid, &Z_IID_IUnknown, sizeof(GUID)) == 0) {
        o->refs++;
        o->addref_calls++;
        *ppv = self;
        return Z_S_OK;
    }
    return Z_E_NOINTERFACE;
}

static ULONG WINAPI guest_outer_addref(Z_IUnknown *self) {
    GuestOuter *o = (GuestOuter *)self;
    o->addref_calls++;
    o->refs++;
    return (ULONG)o->refs;
}

static ULONG WINAPI guest_outer_release(Z_IUnknown *self) {
    GuestOuter *o = (GuestOuter *)self;
    o->release_calls++;
    o->refs--;
    return (ULONG)o->refs;
}

static const Z_IUnknownVtbl g_guest_outer_vtbl = {
    guest_outer_qi,
    guest_outer_addref,
    guest_outer_release,
};

static void init_guest_outer(GuestOuter *o) {
    memset(o, 0, sizeof(*o));
    o->base.lpVtbl = &g_guest_outer_vtbl;
    o->refs = 1;
}

// Guest IRASCallback implementation tracking refcounts, unexpected dial notifications,
// and reentrant HandsOffCallback / Release behavior.
typedef struct GuestRasCallback {
    void **lpVtbl;
    LONG refs;
    LONG qi_calls;
    LONG addref_calls;
    LONG release_calls;
    LONG notify_calls;
    Z_IRASTransport *handsoff_on_addref;
    Z_IRASTransport *handsoff_on_release;
    Z_IRASTransport *release_transport_on_addref;
    Z_IRASTransport *release_transport_on_release;
    HRESULT addref_reenter_hr;
    HRESULT release_reenter_hr;
    int released_transport_in_addref;
    int released_transport_in_release;
} GuestRasCallback;

static HRESULT WINAPI guest_cb_qi(void *self, const GUID *riid, void **ppv) {
    GuestRasCallback *cb = (GuestRasCallback *)self;
    cb->qi_calls++;
    if (!ppv) return Z_E_POINTER;
    *ppv = NULL;
    if (!riid) return Z_E_POINTER;
    if (memcmp(riid, &Z_IID_IUnknown, sizeof(GUID)) == 0) {
        cb->refs++;
        cb->addref_calls++;
        *ppv = self;
        return Z_S_OK;
    }
    return Z_E_NOINTERFACE;
}

static ULONG WINAPI guest_cb_addref(void *self) {
    GuestRasCallback *cb = (GuestRasCallback *)self;
    cb->addref_calls++;
    cb->refs++;
    if (cb->handsoff_on_addref != NULL) {
        Z_IRASTransport *tr = cb->handsoff_on_addref;
        cb->handsoff_on_addref = NULL;
        cb->addref_reenter_hr = tr->lpVtbl->HandsOffCallback(tr);
    }
    if (cb->release_transport_on_addref != NULL) {
        Z_IRASTransport *tr = cb->release_transport_on_addref;
        cb->release_transport_on_addref = NULL;
        (void)tr->lpVtbl->Release(tr);
        cb->released_transport_in_addref = 1;
    }
    return (ULONG)cb->refs;
}

static ULONG WINAPI guest_cb_release(void *self) {
    GuestRasCallback *cb = (GuestRasCallback *)self;
    cb->release_calls++;
    cb->refs--;
    if (cb->handsoff_on_release != NULL) {
        Z_IRASTransport *tr = cb->handsoff_on_release;
        cb->handsoff_on_release = NULL;
        cb->release_reenter_hr = tr->lpVtbl->HandsOffCallback(tr);
    }
    if (cb->release_transport_on_release != NULL) {
        Z_IRASTransport *tr = cb->release_transport_on_release;
        cb->release_transport_on_release = NULL;
        (void)tr->lpVtbl->Release(tr);
        cb->released_transport_in_release = 1;
    }
    return (ULONG)cb->refs;
}

static HRESULT WINAPI guest_cb_unexpected_notify(void *self) {
    GuestRasCallback *cb = (GuestRasCallback *)self;
    cb->notify_calls++;
    return Z_E_NOTIMPL;
}

// IRASCallback has IUnknown (0..2) plus OnRasDialStatus/OnReconnect/etc. (3..6).
static void *g_guest_cb_vtbl[7] = {
    (void *)guest_cb_qi,
    (void *)guest_cb_addref,
    (void *)guest_cb_release,
    (void *)guest_cb_unexpected_notify,
    (void *)guest_cb_unexpected_notify,
    (void *)guest_cb_unexpected_notify,
    (void *)guest_cb_unexpected_notify,
};

static void init_guest_cb(GuestRasCallback *cb) {
    memset(cb, 0, sizeof(*cb));
    cb->lpVtbl = g_guest_cb_vtbl;
    cb->refs = 1;
    cb->addref_reenter_hr = Z_E_NOTIMPL;
    cb->release_reenter_hr = Z_E_NOTIMPL;
}

static uint32_t read_u32_unaligned(const uint8_t *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void write_u32_unaligned(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static int verify_zero_server_info(Z_IRASTransport *ras) {
    uint8_t buf[Z_INETSERVER_SIZE + 4];
    memset(buf, 0x5A, sizeof(buf));
    if (ras->lpVtbl->GetServerInfo(ras, buf + 1) != Z_S_OK) {
        return 0;
    }
    if (buf[0] != 0x5Au || buf[Z_INETSERVER_SIZE + 1] != 0x5Au) {
        return 0;
    }
    for (size_t i = 0; i < Z_INETSERVER_SIZE; i++) {
        if (buf[1 + i] != 0u) {
            return 0;
        }
    }
    return 1;
}

static DWORD create_ras_entry(LPCWSTR name) {
    RASENTRYW entry;
    memset(&entry, 0, sizeof(entry));
    entry.dwSize = (DWORD)sizeof(entry);
    return RasSetEntryPropertiesW(NULL, name, &entry, (DWORD)sizeof(entry), NULL, 0u);
}

static LRESULT cb_find_exact(HWND combo, LPCWSTR text) {
    return SendMessageW(combo, CB_FINDSTRINGEXACT, (WPARAM)(INT_PTR)-1, (LPARAM)text);
}

int main(void) {
    HMODULE h_k32 = GetModuleHandleA("kernel32.dll");
    HMODULE h_user = GetModuleHandleA("user32.dll");
    HMODULE h_inet = LoadLibraryA("inetcomm.dll");
    HMODULE h_rasapi = LoadLibraryA("rasapi32.dll");
    CHECK(h_k32 != NULL && h_user != NULL && h_inet != NULL && h_rasapi != NULL);

    HRESULT co_hr = CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);
    CHECK(co_hr == Z_S_OK || co_hr == Z_S_FALSE);
    HMODULE h_ole = GetModuleHandleA("ole32.dll");
    CHECK(h_ole != NULL);
    CHECK(is_port_builtin(h_k32) && is_port_builtin(h_user) &&
          is_port_builtin(h_ole) && is_port_builtin(h_inet) &&
          is_port_builtin(h_rasapi));

    GET(h_inet, fn_CreateRASTransport, CreateRASTransport);
    CHECK(GetProcAddress(h_inet, MAKEINTRESOURCEA(8)) == (FARPROC)pCreateRASTransport);
    GET(h_inet, fn_DllGetClassObject, DllGetClassObject);
    GET(h_inet, fn_DllCanUnloadNow, DllCanUnloadNow);
    GET(h_rasapi, fn_RasGetErrorStringA, RasGetErrorStringA);

    CHECK(pDllCanUnloadNow() == Z_S_OK);

    // Allocate a two-page region with a NOACCESS second page for bounds checks.
    uint8_t *guard_pair = (uint8_t *)VirtualAlloc(
        NULL, Z_PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    uint8_t *guard_page = guard_pair + Z_PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_page, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    // -----------------------------------------------------------------------
    // 1. DllGetClassObject, factory QI, LockServer unload lock, aggregation,
    //    and ole32 CoCreateInstance / CoGetClassObject
    // -----------------------------------------------------------------------
    {
        void *out = (void *)(uintptr_t)0x1234u;
        CHECK(is_arg_or_ptr(pDllGetClassObject(&Z_CLSID_IRASTransport, &Z_IID_IClassFactory, NULL)));
        CHECK(is_arg_or_ptr(pDllGetClassObject(NULL, &Z_IID_IClassFactory, &out)) && out == NULL);
        out = (void *)(uintptr_t)0x1234u;
        CHECK(is_arg_or_ptr(pDllGetClassObject(&Z_CLSID_IRASTransport, NULL, &out)) && out == NULL);
        out = (void *)(uintptr_t)0x1234u;
        CHECK(pDllGetClassObject(&Z_CLSID_UnknownBad, &Z_IID_IClassFactory, &out) == Z_CLASS_E_CLASSNOTAVAILABLE && out == NULL);
        out = (void *)(uintptr_t)0x1234u;
        CHECK(pDllGetClassObject(&Z_CLSID_IRASTransport, &Z_IID_IRASTransport, &out) == Z_E_NOINTERFACE && out == NULL);
        CHECK(is_arg_or_ptr(pDllGetClassObject(&Z_CLSID_IRASTransport, &Z_IID_IClassFactory, (void **)(guard_page - 4))));
        CHECK(pDllCanUnloadNow() == Z_S_OK);

        // Factory QI across IUnknown and IClassFactory + identity + rejection.
        Z_IUnknown *cf_unk = NULL;
        CHECK(pDllGetClassObject(&Z_CLSID_IRASTransport, &Z_IID_IUnknown, (void **)&cf_unk) == Z_S_OK && cf_unk != NULL);
        CHECK(pDllCanUnloadNow() == Z_S_FALSE);

        Z_IClassFactory *cf = NULL;
        CHECK(cf_unk->lpVtbl->QueryInterface(cf_unk, &Z_IID_IClassFactory, (void **)&cf) == Z_S_OK && cf != NULL);
        Z_IUnknown *cf_unk2 = NULL;
        CHECK(cf->lpVtbl->QueryInterface(cf, &Z_IID_IUnknown, (void **)&cf_unk2) == Z_S_OK && cf_unk2 == cf_unk);

        void *bad = (void *)(uintptr_t)0x5678u;
        CHECK(cf->lpVtbl->QueryInterface(cf, &Z_IID_IRASTransport, &bad) == Z_E_NOINTERFACE && bad == NULL);
        bad = (void *)(uintptr_t)0x5678u;
        CHECK(cf->lpVtbl->QueryInterface(cf, &Z_IID_UnknownBad, &bad) == Z_E_NOINTERFACE && bad == NULL);
        CHECK(is_arg_or_ptr(cf->lpVtbl->QueryInterface(cf, &Z_IID_IClassFactory, NULL)));
        bad = (void *)(uintptr_t)0x5678u;
        CHECK(is_arg_or_ptr(cf->lpVtbl->QueryInterface(cf, NULL, &bad)) && bad == NULL);

        CHECK(cf_unk2->lpVtbl->Release(cf_unk2) == 2u);
        CHECK(cf_unk->lpVtbl->Release(cf_unk) == 1u);

        // Nested LockServer(TRUE) keeps DllCanUnloadNow() == S_FALSE after factory release.
        CHECK(cf->lpVtbl->LockServer(cf, TRUE) == Z_S_OK);
        CHECK(cf->lpVtbl->LockServer(cf, TRUE) == Z_S_OK);
        CHECK(cf->lpVtbl->Release(cf) == 0u);
        CHECK(pDllCanUnloadNow() == Z_S_FALSE);

        cf = NULL;
        CHECK(pDllGetClassObject(&Z_CLSID_IRASTransport, &Z_IID_IClassFactory, (void **)&cf) == Z_S_OK && cf != NULL);
        CHECK(cf->lpVtbl->LockServer(cf, FALSE) == Z_S_OK);
        CHECK(cf->lpVtbl->Release(cf) == 0u);
        CHECK(pDllCanUnloadNow() == Z_S_FALSE);

        cf = NULL;
        CHECK(pDllGetClassObject(&Z_CLSID_IRASTransport, &Z_IID_IClassFactory, (void **)&cf) == Z_S_OK && cf != NULL);
        CHECK(cf->lpVtbl->LockServer(cf, FALSE) == Z_S_OK);
        CHECK(cf->lpVtbl->Release(cf) == 0u);
        CHECK(pDllCanUnloadNow() == Z_S_OK);

        // Nonaggregating IClassFactory::CreateInstance checks.
        GuestOuter outer;
        init_guest_outer(&outer);
        cf = NULL;
        CHECK(pDllGetClassObject(&Z_CLSID_IRASTransport, &Z_IID_IClassFactory, (void **)&cf) == Z_S_OK && cf != NULL);

        void *agg = (void *)(uintptr_t)0x9999u;
        CHECK(cf->lpVtbl->CreateInstance(cf, (IUnknown *)(void *)&outer.base, &Z_IID_IUnknown, &agg) ==
              Z_CLASS_E_NOAGGREGATION && agg == NULL);
        agg = (void *)(uintptr_t)0x9999u;
        CHECK(cf->lpVtbl->CreateInstance(cf, (IUnknown *)(void *)&outer.base, &Z_IID_IRASTransport, &agg) ==
              Z_CLASS_E_NOAGGREGATION && agg == NULL);
        CHECK(outer.refs == 1 && outer.qi_calls == 0 && outer.addref_calls == 0 && outer.release_calls == 0);

        CHECK(is_arg_or_ptr(cf->lpVtbl->CreateInstance(cf, NULL, &Z_IID_IRASTransport, NULL)));
        agg = (void *)(uintptr_t)0x9999u;
        CHECK(is_arg_or_ptr(cf->lpVtbl->CreateInstance(cf, NULL, NULL, &agg)) && agg == NULL);
        agg = (void *)(uintptr_t)0x9999u;
        CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &Z_IID_UnknownBad, &agg) == Z_E_NOINTERFACE && agg == NULL);
        agg = (void *)(uintptr_t)0x9999u;
        CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &Z_IID_IIMAPTransport, &agg) == Z_E_NOINTERFACE && agg == NULL);

        Z_IUnknown *u_obj = NULL;
        Z_IRASTransport *it_obj = NULL;
        Z_IRASTransport *ras_obj = NULL;
        CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &Z_IID_IUnknown, (void **)&u_obj) == Z_S_OK && u_obj != NULL);
        CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &Z_IID_IInternetTransport, (void **)&it_obj) == Z_S_OK && it_obj != NULL);
        CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &Z_IID_IRASTransport, (void **)&ras_obj) == Z_S_OK && ras_obj != NULL);
        CHECK(cf->lpVtbl->Release(cf) == 0u);
        CHECK(pDllCanUnloadNow() == Z_S_FALSE);

        CHECK(it_obj->lpVtbl->GetIXPType(it_obj) == Z_IXP_RAS);
        CHECK(ras_obj->lpVtbl->GetIXPType(ras_obj) == Z_IXP_RAS);
        CHECK(u_obj->lpVtbl->Release(u_obj) == 0u);
        CHECK(it_obj->lpVtbl->Release(it_obj) == 0u);
        CHECK(pDllCanUnloadNow() == Z_S_FALSE);
        CHECK(ras_obj->lpVtbl->Release(ras_obj) == 0u);
        CHECK(pDllCanUnloadNow() == Z_S_OK);

        // Linked ole32 CoCreateInstance & CoGetClassObject activation + aggregation rejection.
        void *co_agg = (void *)(uintptr_t)0x4321u;
        CHECK(CoCreateInstance(&Z_CLSID_IRASTransport, (IUnknown *)(void *)&outer.base,
                               CLSCTX_INPROC_SERVER, &Z_IID_IUnknown, &co_agg) ==
              Z_CLASS_E_NOAGGREGATION && co_agg == NULL);
        co_agg = (void *)(uintptr_t)0x4321u;
        CHECK(CoCreateInstance(&Z_CLSID_IRASTransport, (IUnknown *)(void *)&outer.base,
                               CLSCTX_INPROC_SERVER, &Z_IID_IRASTransport, &co_agg) ==
              Z_CLASS_E_NOAGGREGATION && co_agg == NULL);
        CHECK(outer.refs == 1 && outer.qi_calls == 0 && outer.addref_calls == 0 && outer.release_calls == 0);

        Z_IRASTransport *co_ras = NULL;
        CHECK(CoCreateInstance(&Z_CLSID_IRASTransport, NULL, CLSCTX_INPROC_SERVER,
                               &Z_IID_IRASTransport, (void **)&co_ras) == Z_S_OK && co_ras != NULL);
        CHECK(pDllCanUnloadNow() == Z_S_FALSE);
        CHECK(co_ras->lpVtbl->GetIXPType(co_ras) == Z_IXP_RAS);
        CHECK(co_ras->lpVtbl->Release(co_ras) == 0u);
        CHECK(pDllCanUnloadNow() == Z_S_OK);

        Z_IClassFactory *co_cf = NULL;
        CHECK(CoGetClassObject(&Z_CLSID_IRASTransport, CLSCTX_INPROC_SERVER, NULL,
                               &Z_IID_IClassFactory, (void **)&co_cf) == Z_S_OK && co_cf != NULL);
        CHECK(pDllCanUnloadNow() == Z_S_FALSE);
        CHECK(co_cf->lpVtbl->Release(co_cf) == 0u);
        CHECK(pDllCanUnloadNow() == Z_S_OK);
    }

    // -----------------------------------------------------------------------
    // 2. CreateRASTransport factory & IRASTransport QI
    // -----------------------------------------------------------------------
    CHECK(pCreateRASTransport(NULL) == Z_E_INVALIDARG);
    CHECK(is_arg_or_ptr(pCreateRASTransport((void **)(guard_page - 4))));
    CHECK(is_arg_or_ptr(pCreateRASTransport((void **)guard_page)));
    CHECK(pDllCanUnloadNow() == Z_S_OK);

    Z_IRASTransport *ras = NULL;
    CHECK(pCreateRASTransport((void **)&ras) == Z_S_OK && ras != NULL);
    CHECK(pDllCanUnloadNow() == Z_S_FALSE);
    CHECK(ras->lpVtbl->AddRef(ras) == 2u);
    CHECK(ras->lpVtbl->Release(ras) == 1u);

    {
        const GUID *supported[3] = {
            &Z_IID_IUnknown,
            &Z_IID_IInternetTransport,
            &Z_IID_IRASTransport,
        };
        for (int i = 0; i < 3; i++) {
            void *qi_out = NULL;
            CHECK(ras->lpVtbl->QueryInterface(ras, supported[i], &qi_out) == Z_S_OK);
            CHECK(qi_out == (void *)ras);
            CHECK(ras->lpVtbl->Release((Z_IRASTransport *)qi_out) == 1u);
        }

        // Aliased riid == ppv on IRASTransport::QueryInterface.
        union {
            GUID guid;
            void *ptr;
        } alias_qi;
        alias_qi.guid = Z_IID_IRASTransport;
        CHECK(ras->lpVtbl->QueryInterface(ras, &alias_qi.guid, &alias_qi.ptr) == Z_S_OK);
        CHECK(alias_qi.ptr == (void *)ras);
        CHECK(ras->lpVtbl->Release((Z_IRASTransport *)alias_qi.ptr) == 1u);

        // Unsupported IIDs and invalid args.
        const GUID *rejected[4] = {
            &Z_IID_IIMAPTransport,
            &Z_IID_INNTPTransport,
            &Z_IID_IClassFactory,
            &Z_IID_UnknownBad,
        };
        for (int i = 0; i < 4; i++) {
            void *bad_out = (void *)(uintptr_t)0x2468u;
            CHECK(ras->lpVtbl->QueryInterface(ras, rejected[i], &bad_out) == Z_E_NOINTERFACE);
            CHECK(bad_out == NULL);
        }
        CHECK(is_arg_or_ptr(ras->lpVtbl->QueryInterface(ras, &Z_IID_IUnknown, NULL)));
        void *null_iid_out = (void *)(uintptr_t)0x2468u;
        CHECK(is_arg_or_ptr(ras->lpVtbl->QueryInterface(ras, NULL, &null_iid_out)) && null_iid_out == NULL);
        CHECK(is_arg_or_ptr(ras->lpVtbl->QueryInterface(ras, &Z_IID_IUnknown, (void **)(guard_page - 4))));
    }

    // -----------------------------------------------------------------------
    // 3. Disconnected state before InitNew (slots 3..11, 13, 15..17)
    // -----------------------------------------------------------------------
    CHECK(ras->lpVtbl->GetIXPType(ras) == Z_IXP_RAS);

    // Slot 3: GetServerInfo copies zeroed 0x518 bytes.
    CHECK(is_arg_or_ptr(ras->lpVtbl->GetServerInfo(ras, NULL)));
    CHECK(is_arg_or_ptr(ras->lpVtbl->GetServerInfo(ras, guard_page - (Z_INETSERVER_SIZE - 4u))));
    CHECK(verify_zero_server_info(ras));

    // Slot 5: IsState before InitNew returns IXP_E_NOT_INIT (0x800ccc0c) for all states.
    CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_CONNECTED) == Z_IXP_E_NOT_INIT);
    CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_BUSY) == Z_IXP_E_NOT_INIT);
    CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_READY) == Z_IXP_E_NOT_INIT);
    CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_AUTHENTICATED) == Z_IXP_E_NOT_INIT);
    CHECK(ras->lpVtbl->IsState(ras, 99u) == Z_IXP_E_NOT_INIT);

    // Slot 6: InetServerFromAccount is E_NOTIMPL and never dereferences pAccount.
    {
        uint8_t srv_tmp[Z_INETSERVER_SIZE];
        memset(srv_tmp, 0, sizeof(srv_tmp));
        CHECK(ras->lpVtbl->InetServerFromAccount(ras, NULL, NULL) == Z_E_NOTIMPL);
        CHECK(ras->lpVtbl->InetServerFromAccount(ras, (void *)(uintptr_t)0x1234u, srv_tmp) == Z_E_NOTIMPL);
    }

    // Slots 8, 9, 10, 11 before InitNew.
    CHECK(ras->lpVtbl->HandsOffCallback(ras) == Z_S_FALSE);
    CHECK(ras->lpVtbl->Disconnect(ras) == Z_S_OK);
    CHECK(ras->lpVtbl->DropConnection(ras) == Z_S_OK);
    {
        DWORD st = 0xDEADBEEFu;
        CHECK(ras->lpVtbl->GetStatus(ras, &st) == Z_E_NOTIMPL);
        CHECK(ras->lpVtbl->GetStatus(ras, NULL) == Z_E_NOTIMPL);
    }

    // Slot 13: GetCurrentConnectoid validation and not-connected result.
    {
        char conn_buf[Z_CONNECTOID_MIN_CCH + 4];
        memset(conn_buf, 0xAA, sizeof(conn_buf));
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetCurrentConnectoid(ras, NULL, Z_CONNECTOID_MIN_CCH)));
        CHECK(ras->lpVtbl->GetCurrentConnectoid(ras, conn_buf, 0u) == Z_E_INVALIDARG);
        CHECK(ras->lpVtbl->GetCurrentConnectoid(ras, conn_buf, Z_CONNECTOID_MIN_CCH - 1u) == Z_E_INVALIDARG);
        CHECK(ras->lpVtbl->GetCurrentConnectoid(ras, conn_buf, Z_CONNECTOID_MIN_CCH) == Z_IXP_E_NOT_CONNECTED);
        CHECK(ras->lpVtbl->GetCurrentConnectoid(ras, conn_buf + 1, Z_CONNECTOID_MIN_CCH) == Z_IXP_E_NOT_CONNECTED);
        HRESULT guard_cc_hr = ras->lpVtbl->GetCurrentConnectoid(
            ras, (LPSTR)(guard_page - 16), Z_CONNECTOID_MIN_CCH);
        CHECK(guard_cc_hr == Z_E_POINTER || guard_cc_hr == Z_IXP_E_NOT_CONNECTED);
    }

    // Slot 15: FillConnectoidCombo before InitNew on a live same-thread built-in
    // non-owner-draw Unicode ComboBox with real guest RAS entries.
    {
        static const WCHAR kEntryAlpha[] = L"Ras629EntryAlpha";
        static const WCHAR kEntryBeta[] = L"Ras629EntryBeta";
        static const WCHAR kEntryPrefix[] = L"Ras629Entry";
        static const WCHAR kStaleItem[] = L"Ras629StaleItem";
        static const WCHAR kKeepItem[] = L"Ras629KeepItem";

        // Invalid HWNDs -> E_INVALIDARG; NULL error allowed; non-NULL error untouched.
        DWORD ras_err = 0xCAFEBABEu;
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, NULL, 0u, &ras_err) == Z_E_INVALIDARG);
        CHECK(ras_err == 0xCAFEBABEu);
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, NULL, 1u, &ras_err) == Z_E_INVALIDARG);
        CHECK(ras_err == 0xCAFEBABEu);
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, NULL, 0u, NULL) == Z_E_INVALIDARG);
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, NULL, 1u, NULL) == Z_E_INVALIDARG);

        HWND bad_hwnd = (HWND)(uintptr_t)0x12345678u;
        CHECK(IsWindow(bad_hwnd) == FALSE);
        ras_err = 0xCAFEBABEu;
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, bad_hwnd, 0u, &ras_err) == Z_E_INVALIDARG);
        CHECK(ras_err == 0xCAFEBABEu);
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, bad_hwnd, 1u, NULL) == Z_E_INVALIDARG);

        // Live same-thread built-in non-owner-draw Unicode ComboBox.
        HWND parent = CreateWindowExW(
            0u, L"Static", NULL, WS_POPUP,
            0, 0, 240, 180, NULL, NULL, NULL, NULL);
        CHECK(parent != NULL && IsWindow(parent) != FALSE);

        HWND combo = CreateWindowExW(
            0u, L"ComboBox", NULL, WS_CHILD | CBS_DROPDOWNLIST,
            8, 8, 200, 120, parent, (HMENU)(uintptr_t)1u, NULL, NULL);
        CHECK(combo != NULL && IsWindow(combo) != FALSE && IsWindowUnicode(combo) != FALSE);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 0);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == CB_ERR);

        // Empty phonebook: TRUE preserves existing item/selection; FALSE resets combo.
        CHECK(SendMessageW(combo, CB_ADDSTRING, 0u, (LPARAM)kStaleItem) == 0);
        CHECK(SendMessageW(combo, CB_SETCURSEL, 0u, 0) == 0);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 1);
        CHECK(cb_find_exact(combo, kStaleItem) == 0);

        ras_err = 0x13572468u;
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 1u, &ras_err) == Z_S_OK);
        CHECK(ras_err == 0x13572468u);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 1);
        CHECK(cb_find_exact(combo, kStaleItem) == 0);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == 0);

        ras_err = 0x24681357u;
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 0u, &ras_err) == Z_S_OK);
        CHECK(ras_err == 0x24681357u);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 0);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == CB_ERR);
        CHECK(cb_find_exact(combo, kStaleItem) == CB_ERR);

        // Empty phonebook with NULL optionalError.
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 0u, NULL) == Z_S_OK);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 0);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == CB_ERR);

        // First real RAS entry (zeroed properties, no secrets, no dialing).
        CHECK(create_ras_entry(kEntryAlpha) == (DWORD)ERROR_SUCCESS);

        // 1 entry, updateOnly=FALSE: resets stale item, adds Alpha, leaves no selection.
        CHECK(SendMessageW(combo, CB_ADDSTRING, 0u, (LPARAM)kStaleItem) == 0);
        CHECK(SendMessageW(combo, CB_SETCURSEL, 0u, 0) == 0);
        ras_err = 0xA1B2C3D4u;
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 0u, &ras_err) == Z_S_OK);
        CHECK(ras_err == 0xA1B2C3D4u);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 1);
        CHECK(cb_find_exact(combo, kStaleItem) == CB_ERR);
        CHECK(cb_find_exact(combo, kEntryAlpha) == 0);
        CHECK(cb_find_exact(combo, kEntryPrefix) == CB_ERR);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == CB_ERR);

        // 1 entry, updateOnly=TRUE: keeps existing item, adds & selects newly added entry.
        CHECK(SendMessageW(combo, CB_RESETCONTENT, 0u, 0) >= 0);
        CHECK(SendMessageW(combo, CB_ADDSTRING, 0u, (LPARAM)kKeepItem) == 0);
        CHECK(SendMessageW(combo, CB_SETCURSEL, 0u, 0) == 0);
        ras_err = 0xB2C3D4E5u;
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 1u, &ras_err) == Z_S_OK);
        CHECK(ras_err == 0xB2C3D4E5u);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 2);
        LRESULT idx_keep = cb_find_exact(combo, kKeepItem);
        LRESULT idx_alpha = cb_find_exact(combo, kEntryAlpha);
        CHECK(idx_keep >= 0 && idx_alpha >= 0 && idx_keep != idx_alpha);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == idx_alpha);

        // Repeat updateOnly=TRUE with no new entries: avoids duplicates, keeps selection.
        CHECK(SendMessageW(combo, CB_SETCURSEL, (WPARAM)idx_keep, 0) == idx_keep);
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 1u, NULL) == Z_S_OK);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 2);
        CHECK(cb_find_exact(combo, kKeepItem) == idx_keep);
        CHECK(cb_find_exact(combo, kEntryAlpha) == idx_alpha);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == idx_keep);

        // Second real RAS entry exercises RasEnumEntriesW buffer resize (> 1 entry).
        CHECK(create_ras_entry(kEntryBeta) == (DWORD)ERROR_SUCCESS);

        // 2 entries, updateOnly=TRUE: keeps existing + Alpha (no duplicate), adds & selects Beta.
        ras_err = 0xC3D4E5F6u;
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 1u, &ras_err) == Z_S_OK);
        CHECK(ras_err == 0xC3D4E5F6u);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 3);
        LRESULT idx_keep2 = cb_find_exact(combo, kKeepItem);
        LRESULT idx_alpha2 = cb_find_exact(combo, kEntryAlpha);
        LRESULT idx_beta2 = cb_find_exact(combo, kEntryBeta);
        CHECK(idx_keep2 >= 0 && idx_alpha2 >= 0 && idx_beta2 >= 0);
        CHECK(idx_keep2 != idx_alpha2 && idx_keep2 != idx_beta2 && idx_alpha2 != idx_beta2);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == idx_beta2);

        // Repeat 2-entry updateOnly=TRUE with all entries present: no duplicates, selection kept.
        CHECK(SendMessageW(combo, CB_SETCURSEL, (WPARAM)idx_keep2, 0) == idx_keep2);
        ras_err = 0xD4E5F607u;
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 1u, &ras_err) == Z_S_OK);
        CHECK(ras_err == 0xD4E5F607u);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 3);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == idx_keep2);

        // 2 entries, updateOnly=FALSE: resets KeepItem, adds both entries, leaves no selection.
        ras_err = 0xE5F60718u;
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 0u, &ras_err) == Z_S_OK);
        CHECK(ras_err == 0xE5F60718u);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 2);
        CHECK(cb_find_exact(combo, kKeepItem) == CB_ERR);
        LRESULT idx_alpha3 = cb_find_exact(combo, kEntryAlpha);
        LRESULT idx_beta3 = cb_find_exact(combo, kEntryBeta);
        CHECK(idx_alpha3 >= 0 && idx_beta3 >= 0 && idx_alpha3 != idx_beta3);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == CB_ERR);

        // Duplicate avoidance when both entries occupy indices 0 and 1 (wraparound check).
        CHECK(SendMessageW(combo, CB_SETCURSEL, 0u, 0) == 0);
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 1u, NULL) == Z_S_OK);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 2);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == 0);

        // 2 entries, updateOnly=FALSE with NULL optionalError resets selection too.
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 0u, NULL) == Z_S_OK);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 2);
        CHECK(cb_find_exact(combo, kEntryAlpha) >= 0);
        CHECK(cb_find_exact(combo, kEntryBeta) >= 0);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == CB_ERR);

        // Clean up both RAS entries and verify empty FALSE resets populated combo.
        CHECK(SendMessageW(combo, CB_SETCURSEL, 0u, 0) == 0);
        CHECK(RasDeleteEntryW(NULL, kEntryAlpha) == (DWORD)ERROR_SUCCESS);
        CHECK(RasDeleteEntryW(NULL, kEntryBeta) == (DWORD)ERROR_SUCCESS);

        ras_err = 0xF6071829u;
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 0u, &ras_err) == Z_S_OK);
        CHECK(ras_err == 0xF6071829u);
        CHECK(SendMessageW(combo, CB_GETCOUNT, 0u, 0) == 0);
        CHECK(SendMessageW(combo, CB_GETCURSEL, 0u, 0) == CB_ERR);
        CHECK(cb_find_exact(combo, kEntryAlpha) == CB_ERR);
        CHECK(cb_find_exact(combo, kEntryBeta) == CB_ERR);

        // Destroyed ComboBox HWND -> E_INVALIDARG, optionalError untouched.
        CHECK(DestroyWindow(combo) != FALSE);
        CHECK(IsWindow(combo) == FALSE);
        ras_err = 0x0718293Au;
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 0u, &ras_err) == Z_E_INVALIDARG);
        CHECK(ras_err == 0x0718293Au);
        CHECK(ras->lpVtbl->FillConnectoidCombo(ras, combo, 1u, NULL) == Z_E_INVALIDARG);

        CHECK(DestroyWindow(parent) != FALSE);
        CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_CONNECTED) == Z_IXP_E_NOT_INIT);
    }

    // Slots 16..17: unsupported phonebook/UI operations.
    {
        DWORD ui_res = 0xCAFEBABEu;
        CHECK(ras->lpVtbl->EditConnectoid(ras, NULL, "LocalTestConn", &ui_res) == Z_E_NOTIMPL);
        CHECK(ras->lpVtbl->CreateConnectoid(ras, NULL, &ui_res) == Z_E_NOTIMPL);
    }

    // -----------------------------------------------------------------------
    // 4. Slot 7: Connect before InitNew (LAN / non-RAS vs RAS without dialing)
    // -----------------------------------------------------------------------
    {
        CHECK(is_arg_or_ptr(ras->lpVtbl->Connect(ras, NULL, 0u, 0u)));
        CHECK(is_arg_or_ptr(ras->lpVtbl->Connect(ras, guard_page - Z_INETSERVER_RASCONNTYPE_OFF, 0u, 0u)));
        CHECK(is_arg_or_ptr(ras->lpVtbl->Connect(ras, guard_page - (Z_INETSERVER_RASCONNTYPE_OFF + 2u), 0u, 0u)));

        uint8_t srv_buf[Z_INETSERVER_SIZE + 4];
        memset(srv_buf, 0, sizeof(srv_buf));
        uint8_t *srv = srv_buf + 1; // Unaligned INETSERVER input.

        // Non-secret sentinel bytes in 0..0x3FF must never be copied into GetServerInfo.
        memset(srv, 0x55, Z_INETSERVER_CONNECTOID_OFF);

        // rasconntype != 2 -> IXP_S_RAS_NOT_NEEDED (0x000CCCC0).
        write_u32_unaligned(srv + Z_INETSERVER_RASCONNTYPE_OFF, Z_RAS_CONNECT_LAN);
        CHECK(ras->lpVtbl->Connect(ras, srv, 0u, 0u) == Z_IXP_S_RAS_NOT_NEEDED);
        write_u32_unaligned(srv + Z_INETSERVER_RASCONNTYPE_OFF, Z_RAS_CONNECT_MANUAL);
        CHECK(ras->lpVtbl->Connect(ras, srv, 1u, 1u) == Z_IXP_S_RAS_NOT_NEEDED);
        write_u32_unaligned(srv + Z_INETSERVER_RASCONNTYPE_OFF, 3u);
        CHECK(ras->lpVtbl->Connect(ras, srv, 0u, 0u) == Z_IXP_S_RAS_NOT_NEEDED);

        // rasconntype == 2 with empty connectoid at +0x400 -> IXP_E_RAS_INVALID_CONNECTOID (0x800CCCC5).
        write_u32_unaligned(srv + Z_INETSERVER_RASCONNTYPE_OFF, Z_RAS_CONNECT_RAS);
        srv[Z_INETSERVER_CONNECTOID_OFF] = '\0';
        CHECK(ras->lpVtbl->Connect(ras, srv, 0u, 0u) == Z_IXP_E_RAS_INVALID_CONNECTOID);

        // rasconntype == 2 with non-empty connectoid before InitNew -> IXP_E_NOT_INIT (0x800CCC0C).
        memcpy(srv + Z_INETSERVER_CONNECTOID_OFF, "NoDialConn", sizeof("NoDialConn"));
        CHECK(ras->lpVtbl->Connect(ras, srv, 0u, 0u) == Z_IXP_E_NOT_INIT);

        // Server info remains zeroed (no fields copied from Connect input).
        CHECK(verify_zero_server_info(ras));
    }

    // -----------------------------------------------------------------------
    // 5. Slot 14: GetRasErrorString (invalid args, alias overlap, genuine rasapi32)
    // -----------------------------------------------------------------------
    {
        char err_buf[260];
        char ref_buf[260];
        DWORD ras_res = 0xDEADBEEFu;

        // Invalid arguments (expect E_INVALIDARG or E_POINTER).
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetRasErrorString(ras, 623u, err_buf, 256u, NULL)));
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetRasErrorString(ras, 0u, err_buf, 256u, &ras_res)));
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetRasErrorString(ras, 623u, NULL, 256u, &ras_res)));
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetRasErrorString(ras, 623u, err_buf, 0u, &ras_res)));
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetRasErrorString(ras, 623u, err_buf, 1u, &ras_res)));
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetRasErrorString(ras, 623u, (LPSTR)(guard_page - 4), 64u, &ras_res)));
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetRasErrorString(ras, 623u, err_buf, 64u, (DWORD *)(guard_page - 2))));

        // Output aliasing/overlap between pszErrorString and pdwRASResult (expect E_INVALIDARG or E_POINTER).
        uint8_t alias_buf[264];
        memset(alias_buf, 0xCC, sizeof(alias_buf));
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetRasErrorString(
            ras, 623u, (LPSTR)alias_buf, 256u, (DWORD *)(void *)alias_buf)));
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetRasErrorString(
            ras, 623u, (LPSTR)alias_buf, 256u, (DWORD *)(void *)(alias_buf + 8))));
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetRasErrorString(
            ras, 623u, (LPSTR)alias_buf, 16u, (DWORD *)(void *)(alias_buf + 14))));
        CHECK(is_arg_or_ptr(ras->lpVtbl->GetRasErrorString(
            ras, 623u, (LPSTR)(alias_buf + 2), 16u, (DWORD *)(void *)alias_buf)));

        // Genuine rasapi32 error string matches RasGetErrorStringA for known RAS codes.
        static const UINT known_codes[3] = { 603u, 623u, 668u };
        for (size_t i = 0; i < 3; i++) {
            memset(ref_buf, 0xA5, sizeof(ref_buf));
            memset(err_buf, 0x5A, sizeof(err_buf));
            DWORD ref_rc = pRasGetErrorStringA(known_codes[i], ref_buf, 256u);
            CHECK(ref_rc == 0u && ref_buf[0] != '\0');
            ras_res = 0xDEADBEEFu;
            CHECK(ras->lpVtbl->GetRasErrorString(ras, known_codes[i], err_buf, 256u, &ras_res) == Z_S_OK);
            CHECK(ras_res == 0u);
            CHECK(strcmp(err_buf, ref_buf) == 0);
        }

        // Unaligned pszErrorString and unaligned pdwRASResult.
        {
            uint8_t dw_raw[8];
            memset(dw_raw, 0xEE, sizeof(dw_raw));
            memset(ref_buf, 0, sizeof(ref_buf));
            memset(err_buf, 0x5A, sizeof(err_buf));
            CHECK(pRasGetErrorStringA(623u, ref_buf, 256u) == 0u);
            CHECK(ras->lpVtbl->GetRasErrorString(
                ras, 623u, err_buf + 1, 256u, (DWORD *)(dw_raw + 1)) == Z_S_OK);
            CHECK(read_u32_unaligned(dw_raw + 1) == 0u);
            CHECK(strcmp(err_buf + 1, ref_buf) == 0);
        }

        // Too-small buffer (cchmax == 4 > 1) delegates to rasapi32 and returns IXP_E_RAS_ERROR.
        {
            char small_ref[8];
            char small_out[8];
            memset(small_ref, 0x33, sizeof(small_ref));
            memset(small_out, 0x33, sizeof(small_out));
            DWORD ref_small = pRasGetErrorStringA(623u, small_ref, 4u);
            CHECK(ref_small != 0u);
            ras_res = 0u;
            CHECK(ras->lpVtbl->GetRasErrorString(ras, 623u, small_out, 4u, &ras_res) == Z_IXP_E_RAS_ERROR);
            CHECK(ras_res == ref_small);
        }

        // Unknown RAS error code delegates to rasapi32 and returns IXP_E_RAS_ERROR.
        {
            DWORD ref_unk = pRasGetErrorStringA(99999u, ref_buf, 256u);
            CHECK(ref_unk != 0u);
            ras_res = 0u;
            CHECK(ras->lpVtbl->GetRasErrorString(ras, 99999u, err_buf, 256u, &ras_res) == Z_IXP_E_RAS_ERROR);
            CHECK(ras_res == ref_unk);
        }
    }

    // -----------------------------------------------------------------------
    // 6. InitNew, post-InitNew state & Connect, callback replacement,
    //    HandsOffCallback, and reentrant lifetime
    // -----------------------------------------------------------------------
    GuestRasCallback cb1, cb2;
    init_guest_cb(&cb1);
    init_guest_cb(&cb2);

    CHECK(ras->lpVtbl->InitNew(ras, NULL) == Z_E_INVALIDARG);
    CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_CONNECTED) == Z_IXP_E_NOT_INIT);

    CHECK(ras->lpVtbl->InitNew(ras, &cb1) == Z_S_OK);
    CHECK(cb1.addref_calls == 1 && cb1.release_calls == 0 && cb1.refs == 2 && cb1.notify_calls == 0);

    // Slot 5: IsState after InitNew (disconnected).
    CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_CONNECTED) == Z_S_FALSE);
    CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_BUSY) == Z_IXP_E_NOT_CONNECTED);
    CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_READY) == Z_IXP_E_NOT_CONNECTED);
    CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_AUTHENTICATED) == Z_IXP_E_NOT_CONNECTED);
    CHECK(ras->lpVtbl->IsState(ras, 4u) == Z_S_FALSE);
    CHECK(ras->lpVtbl->IsState(ras, 99u) == Z_S_FALSE);
    CHECK(ras->lpVtbl->IsState(ras, 0xFFFFFFFFu) == Z_S_FALSE);

    // Slot 7: Connect after InitNew (LAN succeeds with 0xCCCC0; RAS non-empty returns E_NOTIMPL).
    {
        uint8_t srv[Z_INETSERVER_SIZE];
        memset(srv, 0, sizeof(srv));
        write_u32_unaligned(srv + Z_INETSERVER_RASCONNTYPE_OFF, Z_RAS_CONNECT_LAN);
        CHECK(ras->lpVtbl->Connect(ras, srv, 0u, 0u) == Z_IXP_S_RAS_NOT_NEEDED);
        write_u32_unaligned(srv + Z_INETSERVER_RASCONNTYPE_OFF, Z_RAS_CONNECT_MANUAL);
        CHECK(ras->lpVtbl->Connect(ras, srv, 0u, 0u) == Z_IXP_S_RAS_NOT_NEEDED);

        write_u32_unaligned(srv + Z_INETSERVER_RASCONNTYPE_OFF, Z_RAS_CONNECT_RAS);
        srv[Z_INETSERVER_CONNECTOID_OFF] = '\0';
        CHECK(ras->lpVtbl->Connect(ras, srv, 0u, 0u) == Z_IXP_E_RAS_INVALID_CONNECTOID);

        memcpy(srv + Z_INETSERVER_CONNECTOID_OFF, "NoDialConn", sizeof("NoDialConn"));
        CHECK(ras->lpVtbl->Connect(ras, srv, 0u, 0u) == Z_E_NOTIMPL);
        CHECK(cb1.notify_calls == 0);
        CHECK(verify_zero_server_info(ras));
        CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_CONNECTED) == Z_S_FALSE);
    }

    // Disconnected control slots after InitNew.
    CHECK(ras->lpVtbl->Disconnect(ras) == Z_S_OK);
    CHECK(ras->lpVtbl->DropConnection(ras) == Z_S_OK);
    {
        char conn_buf[Z_CONNECTOID_MIN_CCH];
        CHECK(ras->lpVtbl->GetCurrentConnectoid(ras, conn_buf, Z_CONNECTOID_MIN_CCH) == Z_IXP_E_NOT_CONNECTED);
    }

    // Callback replacement: cb1 -> cb2, then self-replacement cb2 -> cb2.
    CHECK(ras->lpVtbl->InitNew(ras, &cb2) == Z_S_OK);
    CHECK(cb1.release_calls == 1 && cb1.refs == 1);
    CHECK(cb2.addref_calls == 1 && cb2.release_calls == 0 && cb2.refs == 2);

    CHECK(ras->lpVtbl->InitNew(ras, &cb2) == Z_S_OK);
    CHECK(cb2.addref_calls == 2 && cb2.release_calls == 1 && cb2.refs == 2);

    // HandsOffCallback returns S_OK then S_FALSE, and reverts IsState/Connect to uninit.
    CHECK(ras->lpVtbl->HandsOffCallback(ras) == Z_S_OK);
    CHECK(cb2.release_calls == 2 && cb2.refs == 1);
    CHECK(ras->lpVtbl->HandsOffCallback(ras) == Z_S_FALSE);
    CHECK(cb2.release_calls == 2 && cb2.refs == 1);
    CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_CONNECTED) == Z_IXP_E_NOT_INIT);
    CHECK(ras->lpVtbl->IsState(ras, Z_IXP_IS_READY) == Z_IXP_E_NOT_INIT);
    {
        uint8_t srv[Z_INETSERVER_SIZE];
        memset(srv, 0, sizeof(srv));
        write_u32_unaligned(srv + Z_INETSERVER_RASCONNTYPE_OFF, Z_RAS_CONNECT_RAS);
        memcpy(srv + Z_INETSERVER_CONNECTOID_OFF, "NoDialConn", sizeof("NoDialConn"));
        CHECK(ras->lpVtbl->Connect(ras, srv, 0u, 0u) == Z_IXP_E_NOT_INIT);
        write_u32_unaligned(srv + Z_INETSERVER_RASCONNTYPE_OFF, Z_RAS_CONNECT_LAN);
        CHECK(ras->lpVtbl->Connect(ras, srv, 0u, 0u) == Z_IXP_S_RAS_NOT_NEEDED);
    }

    // Reentrant HandsOffCallback during InitNew replacement (cb2.AddRef -> HandsOffCallback).
    init_guest_cb(&cb1);
    init_guest_cb(&cb2);
    CHECK(ras->lpVtbl->InitNew(ras, &cb1) == Z_S_OK);
    CHECK(cb1.refs == 2);
    cb2.handsoff_on_addref = ras;
    CHECK(ras->lpVtbl->InitNew(ras, &cb2) == Z_S_OK);
    CHECK(cb2.addref_reenter_hr == Z_S_OK);
    CHECK(cb1.release_calls == 1 && cb1.refs == 1);
    CHECK(cb2.addref_calls == 1 && cb2.release_calls == 0 && cb2.refs == 2);

    // Reentrant HandsOffCallback during cb2.Release (must see S_FALSE, no double release).
    cb2.handsoff_on_release = ras;
    CHECK(ras->lpVtbl->HandsOffCallback(ras) == Z_S_OK);
    CHECK(cb2.release_reenter_hr == Z_S_FALSE);
    CHECK(cb2.release_calls == 1 && cb2.refs == 1);

    CHECK(ras->lpVtbl->Release(ras) == 0u);
    CHECK(pDllCanUnloadNow() == Z_S_OK);

    // Reentrant lifetime A: cb.Release drops the last guest reference to the transport
    // during HandsOffCallback.
    {
        Z_IRASTransport *tr = NULL;
        GuestRasCallback cb_drop;
        init_guest_cb(&cb_drop);
        CHECK(pCreateRASTransport((void **)&tr) == Z_S_OK && tr != NULL);
        CHECK(pDllCanUnloadNow() == Z_S_FALSE);
        CHECK(tr->lpVtbl->InitNew(tr, &cb_drop) == Z_S_OK);
        CHECK(cb_drop.refs == 2);
        cb_drop.release_transport_on_release = tr;
        CHECK(tr->lpVtbl->HandsOffCallback(tr) == Z_S_OK);
        CHECK(cb_drop.released_transport_in_release == 1);
        CHECK(cb_drop.release_calls == 1 && cb_drop.refs == 1);
        CHECK(pDllCanUnloadNow() == Z_S_OK);
    }

    // Reentrant lifetime B: new callback AddRef drops the last guest reference to the
    // transport during InitNew replacement.
    {
        Z_IRASTransport *tr = NULL;
        GuestRasCallback cb_old, cb_new;
        init_guest_cb(&cb_old);
        init_guest_cb(&cb_new);
        CHECK(pCreateRASTransport((void **)&tr) == Z_S_OK && tr != NULL);
        CHECK(pDllCanUnloadNow() == Z_S_FALSE);
        CHECK(tr->lpVtbl->InitNew(tr, &cb_old) == Z_S_OK);
        CHECK(cb_old.refs == 2);
        cb_new.release_transport_on_addref = tr;
        HRESULT re_hr = tr->lpVtbl->InitNew(tr, &cb_new);
        CHECK(re_hr == Z_E_INVALIDARG || re_hr == Z_S_OK);
        CHECK(cb_new.released_transport_in_addref == 1);
        CHECK(cb_old.release_calls == 1 && cb_old.refs == 1);
        CHECK(cb_new.addref_calls == 1 && cb_new.release_calls == 1 && cb_new.refs == 1);
        CHECK(pDllCanUnloadNow() == Z_S_OK);
    }

    // Reentrant lifetime C: old callback Release drops the last guest reference to the
    // transport during InitNew replacement.
    {
        Z_IRASTransport *tr = NULL;
        GuestRasCallback cb_old, cb_new;
        init_guest_cb(&cb_old);
        init_guest_cb(&cb_new);
        CHECK(pCreateRASTransport((void **)&tr) == Z_S_OK && tr != NULL);
        CHECK(pDllCanUnloadNow() == Z_S_FALSE);
        CHECK(tr->lpVtbl->InitNew(tr, &cb_old) == Z_S_OK);
        CHECK(cb_old.refs == 2);
        cb_old.release_transport_on_release = tr;
        CHECK(tr->lpVtbl->InitNew(tr, &cb_new) == Z_S_OK);
        CHECK(cb_old.released_transport_in_release == 1);
        CHECK(cb_old.release_calls == 1 && cb_old.refs == 1);
        CHECK(cb_new.addref_calls == 1 && cb_new.release_calls == 1 && cb_new.refs == 1);
        CHECK(pDllCanUnloadNow() == Z_S_OK);
    }

    // Final transport Release releases its held callback cleanly.
    {
        Z_IRASTransport *tr = NULL;
        GuestRasCallback cb_hold;
        init_guest_cb(&cb_hold);
        CHECK(pCreateRASTransport((void **)&tr) == Z_S_OK && tr != NULL);
        CHECK(tr->lpVtbl->InitNew(tr, &cb_hold) == Z_S_OK);
        CHECK(cb_hold.refs == 2);
        CHECK(tr->lpVtbl->Release(tr) == 0u);
        CHECK(cb_hold.release_calls == 1 && cb_hold.refs == 1);
        CHECK(pDllCanUnloadNow() == Z_S_OK);
    }

    CoUninitialize();
    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE) == TRUE);
    CHECK(FreeLibrary(h_rasapi) == TRUE);
    CHECK(FreeLibrary(h_inet) == TRUE);

    puts("PASS zero_ras629");
    return 0;
}
