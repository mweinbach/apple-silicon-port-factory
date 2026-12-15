// Dynamic Win64 guest test for verified retail x64 mmdevapi.dll cache purge
// and teardown ordinals (MMDevAPI.DLL 10.0.10240.16384, SHA-256
// 00a8b3f7451f01b9368c7f105983a278dbf1850676799bd6db8b991e3f74596e):
//   #15 (RVA 0x1b6f0): HRESULT WINAPI (void)
//       Purges the process-global endpoint COM identity cache (0xbd62 / 0x1af40)
//       without disturbing held IMMDevice references or the #10/#11 notification bus.
//   #2  (RVA 0x015e0): HRESULT WINAPI (void)
//       Invokes #15 to purge the endpoint COM identity cache, unloads the
//       internal DLL cache, and tears down the #10/#11 notification bus.
//
// Exercises #15 and #2 across held IMMDevice COM identities obtained through
// GetDefaultAudioEndpoint, GetDevice (same/second enumerator & case-folded ID),
// and IMMDeviceCollection::Item, verifying old refs remain usable after purge,
// fresh lookups yield a new shared COM identity, and #10/#11/#12/#16
// notification bus lifetime & re-registration behave cleanly.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define ORD(m, n) ((void *)GetProcAddress((m), MAKEINTRESOURCEA(n)))
#define SYM(m, name) ((void *)GetProcAddress((m), #name))

#ifndef E_NOTFOUND
#define E_NOTFOUND ((HRESULT)0x80070490L)
#endif

#define C401_ERENDER             0u
#define C401_ECAPTURE            1u
#define C401_ECONSOLE            0u
#define C401_DEVICE_STATE_ACTIVE 1u
#define C401_STGM_READ           0u
#define C401_VT_LPWSTR           31u

typedef struct {
    GUID  fmtid;
    DWORD pid;
} C401PKey;
_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");
_Static_assert(sizeof(C401PKey) == 20, "Win64 PROPERTYKEY size");

typedef struct {
    WORD vt;
    WORD r1;
    WORD r2;
    WORD r3;
    union {
        DWORD    ulVal;
        uint64_t uhVal;
        LPWSTR   pwszVal;
        BYTE     raw[16];
    } u;
} C401PropVariant;
_Static_assert(sizeof(C401PropVariant) == 24, "Win64 PROPVARIANT size");

typedef struct C401PropStore C401PropStore;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(C401PropStore *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(C401PropStore *);
    ULONG   (WINAPI *Release)(C401PropStore *);
    HRESULT (WINAPI *GetCount)(C401PropStore *, DWORD *);
    HRESULT (WINAPI *GetAt)(C401PropStore *, DWORD, C401PKey *);
    HRESULT (WINAPI *GetValue)(C401PropStore *, const C401PKey *, C401PropVariant *);
    HRESULT (WINAPI *SetValue)(C401PropStore *, const C401PKey *, const C401PropVariant *);
    HRESULT (WINAPI *Commit)(C401PropStore *);
} C401PropStoreVtbl;
struct C401PropStore {
    const C401PropStoreVtbl *lpVtbl;
};

typedef struct C401Endpoint C401Endpoint;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(C401Endpoint *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(C401Endpoint *);
    ULONG   (WINAPI *Release)(C401Endpoint *);
    HRESULT (WINAPI *GetDataFlow)(C401Endpoint *, DWORD *);
} C401EndpointVtbl;
struct C401Endpoint {
    const C401EndpointVtbl *lpVtbl;
};

typedef struct C401Device C401Device;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(C401Device *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(C401Device *);
    ULONG   (WINAPI *Release)(C401Device *);
    HRESULT (WINAPI *Activate)(C401Device *, const GUID *, DWORD, void *, void **);
    HRESULT (WINAPI *OpenPropertyStore)(C401Device *, DWORD, C401PropStore **);
    HRESULT (WINAPI *GetId)(C401Device *, LPWSTR *);
    HRESULT (WINAPI *GetState)(C401Device *, DWORD *);
} C401DeviceVtbl;
struct C401Device {
    const C401DeviceVtbl *lpVtbl;
};

typedef struct C401Collection C401Collection;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(C401Collection *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(C401Collection *);
    ULONG   (WINAPI *Release)(C401Collection *);
    HRESULT (WINAPI *GetCount)(C401Collection *, DWORD *);
    HRESULT (WINAPI *Item)(C401Collection *, DWORD, C401Device **);
} C401CollectionVtbl;
struct C401Collection {
    const C401CollectionVtbl *lpVtbl;
};

typedef struct C401Enumerator C401Enumerator;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(C401Enumerator *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(C401Enumerator *);
    ULONG   (WINAPI *Release)(C401Enumerator *);
    HRESULT (WINAPI *EnumAudioEndpoints)(C401Enumerator *, DWORD, DWORD, C401Collection **);
    HRESULT (WINAPI *GetDefaultAudioEndpoint)(C401Enumerator *, DWORD, DWORD, C401Device **);
    HRESULT (WINAPI *GetDevice)(C401Enumerator *, LPCWSTR, C401Device **);
    HRESULT (WINAPI *RegisterEndpointNotificationCallback)(C401Enumerator *, void *);
    HRESULT (WINAPI *UnregisterEndpointNotificationCallback)(C401Enumerator *, void *);
} C401EnumeratorVtbl;
struct C401Enumerator {
    const C401EnumeratorVtbl *lpVtbl;
};

typedef struct C401Factory C401Factory;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(C401Factory *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(C401Factory *);
    ULONG   (WINAPI *Release)(C401Factory *);
    HRESULT (WINAPI *CreateInstance)(C401Factory *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(C401Factory *, BOOL);
} C401FactoryVtbl;
struct C401Factory {
    const C401FactoryVtbl *lpVtbl;
};

// Guest COM notification sink for #10/#11/#12.
typedef struct C401NotifySink C401NotifySink;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(C401NotifySink *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(C401NotifySink *);
    ULONG   (WINAPI *Release)(C401NotifySink *);
    HRESULT (WINAPI *OnNotification)(C401NotifySink *, const BYTE *);
} C401NotifySinkVtbl;

struct C401NotifySink {
    const C401NotifySinkVtbl *lpVtbl;
    LONG     refs;
    DWORD    calls;
    DWORD    seen_size;
    DWORD    seen_mask;
    uint64_t seen_pid;
    uint64_t seen_flags;
    DWORD    seen_tag;
    LONG     refs_during_cb;
};

static HRESULT WINAPI sink_qi(C401NotifySink *self, const GUID *riid, void **out) {
    (void)self;
    (void)riid;
    if (out) *out = NULL;
    return E_NOINTERFACE;
}

static ULONG WINAPI sink_add_ref(C401NotifySink *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI sink_release(C401NotifySink *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI sink_on_notification(C401NotifySink *self, const BYTE *pkt) {
    self->calls++;
    self->refs_during_cb = self->refs;
    memcpy(&self->seen_size, pkt + 0x00, 4);
    memcpy(&self->seen_mask, pkt + 0x04, 4);
    memcpy(&self->seen_pid, pkt + 0x08, 8);
    memcpy(&self->seen_flags, pkt + 0x10, 8);
    if (self->seen_size >= 0x1Cu) {
        memcpy(&self->seen_tag, pkt + 0x18, 4);
    }
    return S_OK;
}

static const C401NotifySinkVtbl g_sink_vtbl = {
    sink_qi,
    sink_add_ref,
    sink_release,
    sink_on_notification,
};

typedef HRESULT (WINAPI *fn_ord2)(void);
typedef HRESULT (WINAPI *fn_ord5)(C401Enumerator **);
typedef HRESULT (WINAPI *fn_ord10)(DWORD, void *);
typedef HRESULT (WINAPI *fn_ord11)(void *);
typedef HRESULT (WINAPI *fn_ord12)(const BYTE *, DWORD);
typedef HRESULT (WINAPI *fn_ord15)(void);
typedef HRESULT (WINAPI *fn_ord16)(void);
typedef HRESULT (WINAPI *fn_dll_get_class_object)(const GUID *, const GUID *, void **);
typedef void    (WINAPI *fn_co_task_mem_free)(void *);
typedef HRESULT (WINAPI *fn_prop_variant_clear)(C401PropVariant *);
typedef HRESULT (WINAPI *fn_clsid_from_string)(LPCWSTR, GUID *);

static const GUID G_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID G_IID_IClassFactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID G_CLSID_MMDeviceEnumerator = {
    0xBCDE0395u, 0xE52Fu, 0x467Cu, {0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E}};
static const GUID G_IID_IMMDeviceEnumerator = {
    0xA95664D2u, 0x9614u, 0x4F35u, {0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6}};
static const GUID G_IID_IMMDevice = {
    0xD666063Fu, 0x1587u, 0x4E43u, {0x81, 0xF1, 0xB9, 0x48, 0xE8, 0x07, 0x36, 0x3F}};
static const GUID G_IID_IMMEndpoint = {
    0x1BE09788u, 0x6894u, 0x4089u, {0x85, 0x86, 0x9A, 0x2A, 0x6C, 0x26, 0x5A, 0xC5}};
static const C401PKey G_PKEY_AudioEndpoint_GUID = {
    {0x1DA5D803u, 0xD492u, 0x4EDDu, {0x8C, 0x23, 0xE0, 0xC0, 0xFF, 0xEE, 0x7F, 0x0E}}, 4u};

static fn_co_task_mem_free   g_co_task_mem_free   = NULL;
static fn_prop_variant_clear g_prop_variant_clear = NULL;
static fn_clsid_from_string  g_clsid_from_string  = NULL;

static WCHAR ascii_towlower(WCHAR c) {
    return (c >= L'A' && c <= L'Z') ? (WCHAR)(c + (L'a' - L'A')) : c;
}

static WCHAR ascii_towupper(WCHAR c) {
    return (c >= L'a' && c <= L'z') ? (WCHAR)(c - (L'a' - L'A')) : c;
}

static int wstr_eq_ci(LPCWSTR a, LPCWSTR b) {
    if (!a || !b) return 0;
    while (*a && *b) {
        if (ascii_towlower(*a) != ascii_towlower(*b)) return 0;
        a++;
        b++;
    }
    return *a == 0 && *b == 0;
}

static void copy_upper_wstr(WCHAR *dst, size_t cap, LPCWSTR src) {
    size_t i = 0;
    while (i + 1 < cap && src[i] != 0) {
        dst[i] = ascii_towupper(src[i]);
        i++;
    }
    dst[i] = 0;
}

static void *query_canonical_unknown(C401Device *dev) {
    void *unk = NULL;
    if (!dev) return NULL;
    if (dev->lpVtbl->QueryInterface(dev, &G_IID_IUnknown, &unk) != S_OK || !unk) {
        return NULL;
    }
    ((C401Device *)unk)->lpVtbl->Release((C401Device *)unk);
    return unk;
}

static int read_device_guid(C401Device *dev, GUID *out_guid) {
    C401PropStore *ps = NULL;
    C401PropVariant pv;
    memset(&pv, 0, sizeof(pv));
    if (dev->lpVtbl->OpenPropertyStore(dev, C401_STGM_READ, &ps) != S_OK || !ps) {
        return 0;
    }
    int ok = 0;
    if (ps->lpVtbl->GetValue(ps, &G_PKEY_AudioEndpoint_GUID, &pv) == S_OK &&
        pv.vt == C401_VT_LPWSTR && pv.u.pwszVal != NULL) {
        if (g_clsid_from_string(pv.u.pwszVal, out_guid) == S_OK) {
            ok = 1;
        }
    }
    if (g_prop_variant_clear(&pv) != S_OK) ok = 0;
    if (ps->lpVtbl->Release(ps) != 0u) ok = 0;
    return ok;
}

static int verify_device_usable(C401Device *dev, LPCWSTR expected_id,
                                DWORD expected_flow, const GUID *expected_guid) {
    if (!dev || !expected_id || !expected_guid) return 0;

    void *unk = query_canonical_unknown(dev);
    if (!unk) return 0;

    void *dev_qi = NULL;
    if (dev->lpVtbl->QueryInterface(dev, &G_IID_IMMDevice, &dev_qi) != S_OK ||
        dev_qi != (void *)dev) {
        return 0;
    }
    dev->lpVtbl->Release(dev);

    LPWSTR id = NULL;
    if (dev->lpVtbl->GetId(dev, &id) != S_OK || !id) return 0;
    int id_ok = wstr_eq_ci(id, expected_id);
    g_co_task_mem_free(id);
    if (!id_ok) return 0;

    DWORD state = 0;
    if (dev->lpVtbl->GetState(dev, &state) != S_OK || state != C401_DEVICE_STATE_ACTIVE) {
        return 0;
    }

    GUID got_guid;
    memset(&got_guid, 0, sizeof(got_guid));
    if (!read_device_guid(dev, &got_guid) || memcmp(&got_guid, expected_guid, sizeof(GUID)) != 0) {
        return 0;
    }

    C401Endpoint *ep = NULL;
    if (dev->lpVtbl->QueryInterface(dev, &G_IID_IMMEndpoint, (void **)&ep) != S_OK || !ep) {
        return 0;
    }
    DWORD flow = 0xFFFFFFFFu;
    void *ep_unk = NULL;
    int ep_ok = (ep->lpVtbl->GetDataFlow(ep, &flow) == S_OK && flow == expected_flow) &&
                (ep->lpVtbl->QueryInterface(ep, &G_IID_IUnknown, &ep_unk) == S_OK && ep_unk == unk);
    if (ep_unk) {
        ((C401Device *)ep_unk)->lpVtbl->Release((C401Device *)ep_unk);
    }
    ep->lpVtbl->Release(ep);
    return ep_ok;
}

static int find_item_by_id(C401Enumerator *en, DWORD flow, LPCWSTR target_id,
                           C401Device **out_dev) {
    *out_dev = NULL;
    C401Collection *coll = NULL;
    if (en->lpVtbl->EnumAudioEndpoints(en, flow, C401_DEVICE_STATE_ACTIVE, &coll) != S_OK || !coll) {
        return 0;
    }
    DWORD count = 0;
    if (coll->lpVtbl->GetCount(coll, &count) != S_OK || count == 0u) {
        coll->lpVtbl->Release(coll);
        return 0;
    }
    C401Device *found = NULL;
    for (DWORD i = 0; i < count; i++) {
        C401Device *item = NULL;
        if (coll->lpVtbl->Item(coll, i, &item) != S_OK || !item) {
            continue;
        }
        LPWSTR id = NULL;
        if (item->lpVtbl->GetId(item, &id) == S_OK && id != NULL) {
            int match = wstr_eq_ci(id, target_id);
            g_co_task_mem_free(id);
            if (match && !found) {
                found = item;
                continue;
            }
        }
        item->lpVtbl->Release(item);
    }
    coll->lpVtbl->Release(coll);
    *out_dev = found;
    return found != NULL;
}

static void init_sink(C401NotifySink *s) {
    memset(s, 0, sizeof(*s));
    s->lpVtbl = &g_sink_vtbl;
    s->refs = 1;
}

static HRESULT send_notify_pkt(fn_ord12 pOrd12, DWORD mask, DWORD tag, DWORD flags) {
    BYTE raw[0x24];
    memset(raw, 0, sizeof(raw));
    BYTE *pkt = raw + 1; // odd-aligned guest packet
    DWORD cb = 0x20u;
    memcpy(pkt + 0x00, &cb, 4);
    memcpy(pkt + 0x04, &mask, 4);
    memcpy(pkt + 0x18, &tag, 4);
    return pOrd12(pkt, flags);
}

int main(void) {
    HMODULE k32   = GetModuleHandleW(L"kernel32.dll");
    HMODULE mmdev = LoadLibraryW(L"mmdevapi.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(k32 != NULL && mmdev != NULL && ole32 != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(mmdev) && is_port_builtin(ole32));

    fn_ord2  pOrd2  = (fn_ord2)ORD(mmdev, 2);
    fn_ord5  pOrd5  = (fn_ord5)ORD(mmdev, 5);
    fn_ord10 pOrd10 = (fn_ord10)ORD(mmdev, 10);
    fn_ord11 pOrd11 = (fn_ord11)ORD(mmdev, 11);
    fn_ord12 pOrd12 = (fn_ord12)ORD(mmdev, 12);
    fn_ord15 pOrd15 = (fn_ord15)ORD(mmdev, 15);
    fn_ord16 pOrd16 = (fn_ord16)ORD(mmdev, 16);
    fn_dll_get_class_object pGetClassObj =
        (fn_dll_get_class_object)SYM(mmdev, DllGetClassObject);

    g_co_task_mem_free   = (fn_co_task_mem_free)SYM(ole32, CoTaskMemFree);
    g_prop_variant_clear = (fn_prop_variant_clear)SYM(ole32, PropVariantClear);
    g_clsid_from_string  = (fn_clsid_from_string)SYM(ole32, CLSIDFromString);

    CHECK(pOrd2 && pOrd5 && pOrd10 && pOrd11 && pOrd12 && pOrd15 && pOrd16 && pGetClassObj);
    CHECK(g_co_task_mem_free && g_prop_variant_clear && g_clsid_from_string);

    void *impls[] = {
        (void *)pOrd2, (void *)pOrd5, (void *)pOrd10, (void *)pOrd11,
        (void *)pOrd12, (void *)pOrd15, (void *)pOrd16, (void *)pGetClassObj,
    };
    for (size_t i = 0; i < sizeof(impls) / sizeof(impls[0]); i++) {
        for (size_t j = i + 1; j < sizeof(impls) / sizeof(impls[0]); j++) {
            CHECK(impls[i] != impls[j]);
        }
    }

    // Initializer, trace and activator have distinct identities.
    const WORD others[] = {3, 13, 14};
    for (size_t i = 0; i < sizeof(others) / sizeof(others[0]); i++) {
        void *fp = ORD(mmdev, others[i]);
        CHECK(fp != NULL && fp != (void *)pOrd2 && fp != (void *)pOrd15);
    }

    // -----------------------------------------------------------------------
    // 1. Baseline idempotent empty-state #15 / #2 calls
    // -----------------------------------------------------------------------
    CHECK(pOrd16() == S_OK);
    CHECK(pOrd15() == S_OK);
    CHECK(pOrd15() == S_OK);
    CHECK(pOrd2() == S_OK);
    CHECK(pOrd2() == S_OK);
    CHECK(pOrd16() == S_OK);

    // -----------------------------------------------------------------------
    // 2. #15 purges endpoint COM identity cache across GetDefaultAudioEndpoint,
    //    GetDevice, and IMMDeviceCollection::Item while keeping old refs usable
    //    and leaving the #10/#11/#12/#16 notification bus intact
    // -----------------------------------------------------------------------
    C401Enumerator *en1 = NULL;
    C401Enumerator *en2 = NULL;
    CHECK(pOrd5(&en1) == S_OK && en1 != NULL);
    {
        C401Factory *fac = NULL;
        CHECK(pGetClassObj(&G_CLSID_MMDeviceEnumerator, &G_IID_IClassFactory, (void **)&fac) == S_OK);
        CHECK(fac != NULL);
        CHECK(fac->lpVtbl->CreateInstance(fac, NULL, &G_IID_IMMDeviceEnumerator, (void **)&en2) == S_OK);
        CHECK(en2 != NULL);
        CHECK(fac->lpVtbl->Release(fac) == 0u);
    }

    C401Device *old_def  = NULL;
    C401Device *old_get  = NULL;
    C401Device *old_get2 = NULL;
    C401Device *old_item = NULL;
    CHECK(en1->lpVtbl->GetDefaultAudioEndpoint(en1, C401_ERENDER, C401_ECONSOLE, &old_def) == S_OK);
    CHECK(old_def != NULL);

    LPWSTR dev_id = NULL;
    CHECK(old_def->lpVtbl->GetId(old_def, &dev_id) == S_OK && dev_id != NULL);
    GUID dev_guid;
    memset(&dev_guid, 0, sizeof(dev_guid));
    CHECK(read_device_guid(old_def, &dev_guid));

    WCHAR upper_id[512];
    copy_upper_wstr(upper_id, sizeof(upper_id) / sizeof(upper_id[0]), dev_id);

    CHECK(en1->lpVtbl->GetDevice(en1, dev_id, &old_get) == S_OK && old_get != NULL);
    CHECK(en2->lpVtbl->GetDevice(en2, upper_id, &old_get2) == S_OK && old_get2 != NULL);
    CHECK(find_item_by_id(en1, C401_ERENDER, dev_id, &old_item) && old_item != NULL);

    void *unk_old = query_canonical_unknown(old_def);
    CHECK(unk_old != NULL);
    CHECK(old_get == old_def && query_canonical_unknown(old_get) == unk_old);
    CHECK(old_get2 == old_def && query_canonical_unknown(old_get2) == unk_old);
    CHECK(old_item == old_def && query_canonical_unknown(old_item) == unk_old);

    // Register a #10 notification sink to confirm #15 does NOT tear down the bus.
    C401NotifySink sink_keep;
    init_sink(&sink_keep);
    CHECK(pOrd10(0x01u, &sink_keep) == S_OK);
    CHECK(sink_keep.refs == 2);
    CHECK(pOrd16() == S_FALSE);

    // Purge endpoint COM identity cache via #15 while all 4 old refs remain held.
    CHECK(pOrd15() == S_OK);

    // Notification bus must survive #15 untouched.
    CHECK(sink_keep.refs == 2);
    CHECK(pOrd16() == S_FALSE);
    CHECK(send_notify_pkt(pOrd12, 0x01u, 0x15150001u, 0x11u) == S_OK);
    CHECK(sink_keep.calls == 1u);
    CHECK(sink_keep.seen_size == 0x20u);
    CHECK(sink_keep.seen_mask == 0x01u);
    CHECK(sink_keep.seen_pid == (uint64_t)GetCurrentProcessId());
    CHECK(sink_keep.seen_flags == 0x11u);
    CHECK(sink_keep.seen_tag == 0x15150001u);
    CHECK(sink_keep.refs_during_cb == 2);

    // Old held endpoint refs must remain alive and fully usable after #15.
    CHECK(verify_device_usable(old_def, dev_id, C401_ERENDER, &dev_guid));
    CHECK(verify_device_usable(old_get, dev_id, C401_ERENDER, &dev_guid));
    CHECK(verify_device_usable(old_get2, dev_id, C401_ERENDER, &dev_guid));
    CHECK(verify_device_usable(old_item, dev_id, C401_ERENDER, &dev_guid));

    // Fresh lookups while old refs are still held must produce a NEW shared COM identity.
    C401Device *mid_def  = NULL;
    C401Device *mid_get  = NULL;
    C401Device *mid_item = NULL;
    CHECK(en1->lpVtbl->GetDefaultAudioEndpoint(en1, C401_ERENDER, C401_ECONSOLE, &mid_def) == S_OK);
    CHECK(mid_def != NULL);
    CHECK(en2->lpVtbl->GetDevice(en2, dev_id, &mid_get) == S_OK && mid_get != NULL);
    CHECK(find_item_by_id(en1, C401_ERENDER, dev_id, &mid_item) && mid_item != NULL);

    void *unk_mid = query_canonical_unknown(mid_def);
    CHECK(unk_mid != NULL);
    CHECK(mid_def != old_def && unk_mid != unk_old);
    CHECK(mid_get == mid_def && query_canonical_unknown(mid_get) == unk_mid);
    CHECK(mid_item == mid_def && query_canonical_unknown(mid_item) == unk_mid);
    CHECK(verify_device_usable(mid_def, dev_id, C401_ERENDER, &dev_guid));

    // Releasing the 4 purged old refs drops cleanly to 0 without affecting mid_*.
    CHECK(old_item->lpVtbl->Release(old_item) == 3u);
    CHECK(old_get2->lpVtbl->Release(old_get2) == 2u);
    CHECK(old_get->lpVtbl->Release(old_get) == 1u);
    CHECK(old_def->lpVtbl->Release(old_def) == 0u);

    CHECK(verify_device_usable(mid_def, dev_id, C401_ERENDER, &dev_guid));
    {
        C401Device *mid_again = NULL;
        CHECK(en1->lpVtbl->GetDevice(en1, upper_id, &mid_again) == S_OK && mid_again == mid_def);
        CHECK(mid_again->lpVtbl->Release(mid_again) >= 3u);
    }

    // -----------------------------------------------------------------------
    // 3. #2 invokes #15 (purging held mid_* endpoint cache) AND tears down the
    //    active #10/#11 notification bus in the same call
    // -----------------------------------------------------------------------
    // Also exercise capture endpoint caching across #2 when a capture device exists.
    C401Device *cap_mid = NULL;
    C401Device *cap_get = NULL;
    LPWSTR      cap_id  = NULL;
    GUID        cap_guid;
    memset(&cap_guid, 0, sizeof(cap_guid));
    int has_cap = 0;
    if (en1->lpVtbl->GetDefaultAudioEndpoint(en1, C401_ECAPTURE, C401_ECONSOLE, &cap_mid) == S_OK &&
        cap_mid != NULL) {
        CHECK(cap_mid->lpVtbl->GetId(cap_mid, &cap_id) == S_OK && cap_id != NULL);
        CHECK(read_device_guid(cap_mid, &cap_guid));
        CHECK(en1->lpVtbl->GetDevice(en1, cap_id, &cap_get) == S_OK && cap_get == cap_mid);
        has_cap = 1;
    }

    C401NotifySink sink_ord2;
    init_sink(&sink_ord2);
    CHECK(pOrd10(0x04u, &sink_ord2) == S_OK);
    CHECK(sink_keep.refs == 2 && sink_ord2.refs == 2);
    CHECK(pOrd16() == S_FALSE);

    // Call #2 while mid_def/mid_get/mid_item (and optional cap_*) + both sinks are active.
    CHECK(pOrd2() == S_OK);

    // #2 must have torn down the #10/#11 notification bus and released all sink refs.
    CHECK(sink_keep.refs == 1 && sink_ord2.refs == 1);
    CHECK(send_notify_pkt(pOrd12, 0x05u, 0x22220001u, 0x22u) == S_OK);
    CHECK(sink_keep.calls == 1u && sink_ord2.calls == 0u);
    CHECK(pOrd11(&sink_keep) == E_NOTFOUND);
    CHECK(pOrd11(&sink_ord2) == E_NOTFOUND);
    CHECK(sink_keep.refs == 1 && sink_ord2.refs == 1);

    // Pre-#2 held endpoint refs must remain alive and usable.
    CHECK(verify_device_usable(mid_def, dev_id, C401_ERENDER, &dev_guid));
    CHECK(verify_device_usable(mid_get, dev_id, C401_ERENDER, &dev_guid));
    CHECK(verify_device_usable(mid_item, dev_id, C401_ERENDER, &dev_guid));

    // Post-#2 lookups while mid_* are still held must produce a NEW shared COM identity.
    C401Device *post_def  = NULL;
    C401Device *post_get  = NULL;
    C401Device *post_item = NULL;
    CHECK(en1->lpVtbl->GetDefaultAudioEndpoint(en1, C401_ERENDER, C401_ECONSOLE, &post_def) == S_OK);
    CHECK(post_def != NULL);
    CHECK(en1->lpVtbl->GetDevice(en1, dev_id, &post_get) == S_OK && post_get != NULL);
    CHECK(find_item_by_id(en2, C401_ERENDER, dev_id, &post_item) && post_item != NULL);

    void *unk_post = query_canonical_unknown(post_def);
    CHECK(unk_post != NULL);
    CHECK(post_def != mid_def && unk_post != unk_mid);
    CHECK(post_get == post_def && query_canonical_unknown(post_get) == unk_post);
    CHECK(post_item == post_def && query_canonical_unknown(post_item) == unk_post);
    CHECK(verify_device_usable(post_def, dev_id, C401_ERENDER, &dev_guid));

    if (has_cap) {
        CHECK(verify_device_usable(cap_mid, cap_id, C401_ECAPTURE, &cap_guid));
        C401Device *cap_post = NULL;
        C401Device *cap_post_get = NULL;
        C401Device *cap_post_item = NULL;
        CHECK(en1->lpVtbl->GetDefaultAudioEndpoint(en1, C401_ECAPTURE, C401_ECONSOLE, &cap_post) == S_OK);
        CHECK(cap_post != NULL && cap_post != cap_mid);
        CHECK(en1->lpVtbl->GetDevice(en1, cap_id, &cap_post_get) == S_OK && cap_post_get == cap_post);
        CHECK(find_item_by_id(en1, C401_ECAPTURE, cap_id, &cap_post_item) && cap_post_item == cap_post);
        CHECK(verify_device_usable(cap_post, cap_id, C401_ECAPTURE, &cap_guid));

        CHECK(cap_get->lpVtbl->Release(cap_get) == 1u);
        CHECK(cap_mid->lpVtbl->Release(cap_mid) == 0u);

        CHECK(pOrd15() == S_OK);
        CHECK(cap_post_item->lpVtbl->Release(cap_post_item) == 2u);
        CHECK(cap_post_get->lpVtbl->Release(cap_post_get) == 1u);
        CHECK(cap_post->lpVtbl->Release(cap_post) == 0u);
        g_co_task_mem_free(cap_id);
    }

    // Release purged pre-#2 render refs cleanly down to 0.
    CHECK(mid_item->lpVtbl->Release(mid_item) == 2u);
    CHECK(mid_get->lpVtbl->Release(mid_get) == 1u);
    CHECK(mid_def->lpVtbl->Release(mid_def) == 0u);

    // Purge post_* and release cleanly down to 0 along with enumerators.
    CHECK(pOrd15() == S_OK);
    CHECK(post_item->lpVtbl->Release(post_item) == 2u);
    CHECK(post_get->lpVtbl->Release(post_get) == 1u);
    CHECK(post_def->lpVtbl->Release(post_def) == 0u);
    g_co_task_mem_free(dev_id);
    CHECK(en2->lpVtbl->Release(en2) == 0u);
    CHECK(en1->lpVtbl->Release(en1) == 0u);

    // -----------------------------------------------------------------------
    // 4. #10/#11/#12/#16 notification bus lifetime across #15, #2, re-use,
    //    and IClassFactory::LockServer preservation
    // -----------------------------------------------------------------------
    CHECK(pOrd16() == S_OK);

    C401NotifySink sink_a;
    C401NotifySink sink_b;
    init_sink(&sink_a);
    init_sink(&sink_b);

    CHECK(pOrd10(0x01u, &sink_a) == S_OK);
    CHECK(pOrd10(0x04u, &sink_b) == S_OK);
    CHECK(sink_a.refs == 2 && sink_b.refs == 2);
    CHECK(pOrd16() == S_FALSE);

    // #15 leaves #10/#11/#12/#16 untouched.
    CHECK(pOrd15() == S_OK);
    CHECK(sink_a.refs == 2 && sink_b.refs == 2);
    CHECK(pOrd16() == S_FALSE);
    CHECK(send_notify_pkt(pOrd12, 0x01u, 0x40100001u, 0x31u) == S_OK);
    CHECK(send_notify_pkt(pOrd12, 0x04u, 0x40100004u, 0x34u) == S_OK);
    CHECK(sink_a.calls == 1u && sink_a.seen_tag == 0x40100001u && sink_a.seen_flags == 0x31u);
    CHECK(sink_b.calls == 1u && sink_b.seen_tag == 0x40100004u && sink_b.seen_flags == 0x34u);

    // #2 tears down the notification bus: releases refs, clears #16, stops #12, #11 -> E_NOTFOUND.
    CHECK(pOrd2() == S_OK);
    CHECK(sink_a.refs == 1 && sink_b.refs == 1);
    CHECK(pOrd16() == S_OK);
    CHECK(send_notify_pkt(pOrd12, 0x05u, 0x4010DEADu, 0x35u) == S_OK);
    CHECK(sink_a.calls == 1u && sink_b.calls == 1u);
    CHECK(pOrd11(&sink_a) == E_NOTFOUND);
    CHECK(pOrd11(&sink_b) == E_NOTFOUND);
    CHECK(sink_a.refs == 1 && sink_b.refs == 1);

    // Re-registering after #2 teardown works cleanly and restores #12 delivery & #16 S_FALSE.
    CHECK(pOrd10(0x02u, &sink_a) == S_OK);
    CHECK(sink_a.refs == 2);
    CHECK(pOrd16() == S_FALSE);
    CHECK(send_notify_pkt(pOrd12, 0x02u, 0x4010C0DEu, 0x77u) == S_OK);
    CHECK(sink_a.calls == 2u);
    CHECK(sink_a.seen_size == 0x20u);
    CHECK(sink_a.seen_mask == 0x02u);
    CHECK(sink_a.seen_pid == (uint64_t)GetCurrentProcessId());
    CHECK(sink_a.seen_flags == 0x77u);
    CHECK(sink_a.seen_tag == 0x4010C0DEu);
    CHECK(sink_a.refs_during_cb == 2);
    CHECK(pOrd11(&sink_a) == S_OK);
    CHECK(sink_a.refs == 1);
    CHECK(pOrd11(&sink_a) == E_NOTFOUND);
    CHECK(pOrd16() == S_OK);

    // #2 tears down #10 sinks without dropping an active IClassFactory::LockServer lock.
    {
        C401Factory *fac = NULL;
        CHECK(pGetClassObj(&G_CLSID_MMDeviceEnumerator, &G_IID_IClassFactory, (void **)&fac) == S_OK);
        CHECK(fac != NULL);
        CHECK(fac->lpVtbl->LockServer(fac, TRUE) == S_OK);
        CHECK(pOrd10(0x08u, &sink_b) == S_OK);
        CHECK(sink_b.refs == 2);
        CHECK(pOrd16() == S_FALSE);

        CHECK(pOrd2() == S_OK);
        CHECK(sink_b.refs == 1);
        CHECK(pOrd11(&sink_b) == E_NOTFOUND);
        CHECK(pOrd16() == S_FALSE); // LockServer still held

        CHECK(fac->lpVtbl->LockServer(fac, FALSE) == S_OK);
        CHECK(pOrd16() == S_OK);
        CHECK(fac->lpVtbl->Release(fac) == 0u);
    }

    // Final idempotent cleanup.
    CHECK(pOrd15() == S_OK);
    CHECK(pOrd2() == S_OK);
    CHECK(pOrd16() == S_OK);

    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(mmdev));

    puts("PASS zero_cache401");
    return 0;
}
