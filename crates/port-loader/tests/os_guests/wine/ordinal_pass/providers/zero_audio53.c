// Dynamic Win64 guest test for verified retail x64 mmdevapi.dll ordinal
// implementations (MMDevAPI.DLL 10.0.10240.16384, SHA-256
// 00a8b3f7451f01b9368c7f105983a278dbf1850676799bd6db8b991e3f74596e):
//   #4   Ord4_CreateRegistryPropertyStore (HKLM-backed IPropertyStore)
//   #5   Ord5_GetMMDeviceEnumerator       (CLSID_MMDeviceEnumerator)
//   #7   Ord7_GetEndpointType             (endpoint ID category digit)
//   #8   Ord8_GetEndpointGuid             (endpoint ID -> PKEY_AudioEndpoint_GUID)
//   #9   Ord9_GetEndpointInstanceId       (hex instance/subunit field at id[7])
//   #10  Ord10_RegisterNotificationClient (guest-local notification bus)
//   #11  Ord11_UnregisterNotificationClient
//   #12  Ord12_SendNotification           (validated callback dispatch)
//   #16  DllCanUnloadNow                  (live locks/stores/clients check)
//
// Also confirms the 6 withheld internal/undocumented ordinal stubs
// (#2, #3, #6, #13, #14, #15) still resolve to distinct non-NULL thunks.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define ORD(m, n) ((void *)GetProcAddress((m), MAKEINTRESOURCEA(n)))
#define SYM(m, name) ((void *)GetProcAddress((m), #name))

#ifndef E_NOTFOUND
#define E_NOTFOUND ((HRESULT)0x80070490L)
#endif
#ifndef E_ACCESSDENIED
#define E_ACCESSDENIED ((HRESULT)0x80070005L)
#endif
#define HR_UNSUPPORTED_TYPE ((HRESULT)0x8007065EL)

#define A53_VT_EMPTY  0u
#define A53_VT_UI4    19u
#define A53_VT_UI8    21u
#define A53_VT_LPSTR  30u
#define A53_VT_LPWSTR 31u
#define A53_VT_BLOB   65u
#define A53_VT_CLSID  72u
#define A53_VT_VECTOR 0x1000u

typedef struct {
    GUID fmtid;
    DWORD pid;
} AUDIO53_PKEY;
_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");
_Static_assert(sizeof(AUDIO53_PKEY) == 20, "Win64 PROPERTYKEY size");

typedef struct {
    WORD vt;
    WORD r1;
    WORD r2;
    WORD r3;
    union {
        DWORD ulVal;
        uint64_t uhVal;
        LPWSTR pwszVal;
        LPSTR pszVal;
        GUID *puuid;
        struct {
            DWORD cbSize;
            BYTE *pBlobData;
        } blob;
        struct {
            DWORD cElems;
            LPWSTR *pElems;
        } calpwstr;
    } u;
} AUDIO53_PV;
_Static_assert(sizeof(AUDIO53_PV) == 24, "Win64 PROPVARIANT size");

typedef struct A53PropStore A53PropStore;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(A53PropStore *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(A53PropStore *);
    ULONG   (WINAPI *Release)(A53PropStore *);
    HRESULT (WINAPI *GetCount)(A53PropStore *, DWORD *);
    HRESULT (WINAPI *GetAt)(A53PropStore *, DWORD, AUDIO53_PKEY *);
    HRESULT (WINAPI *GetValue)(A53PropStore *, const AUDIO53_PKEY *, AUDIO53_PV *);
    HRESULT (WINAPI *SetValue)(A53PropStore *, const AUDIO53_PKEY *, const AUDIO53_PV *);
    HRESULT (WINAPI *Commit)(A53PropStore *);
} A53PropStoreVtbl;
struct A53PropStore {
    const A53PropStoreVtbl *lpVtbl;
};

typedef struct A53Device A53Device;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(A53Device *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(A53Device *);
    ULONG   (WINAPI *Release)(A53Device *);
    HRESULT (WINAPI *Activate)(A53Device *, const GUID *, DWORD, void *, void **);
    HRESULT (WINAPI *OpenPropertyStore)(A53Device *, DWORD, A53PropStore **);
    HRESULT (WINAPI *GetId)(A53Device *, LPWSTR *);
    HRESULT (WINAPI *GetState)(A53Device *, DWORD *);
} A53DeviceVtbl;
struct A53Device {
    const A53DeviceVtbl *lpVtbl;
};

typedef struct A53Enumerator A53Enumerator;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(A53Enumerator *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(A53Enumerator *);
    ULONG   (WINAPI *Release)(A53Enumerator *);
    HRESULT (WINAPI *EnumAudioEndpoints)(A53Enumerator *, DWORD, DWORD, void **);
    HRESULT (WINAPI *GetDefaultAudioEndpoint)(A53Enumerator *, DWORD, DWORD, A53Device **);
    HRESULT (WINAPI *GetDevice)(A53Enumerator *, LPCWSTR, A53Device **);
    HRESULT (WINAPI *RegisterEndpointNotificationCallback)(A53Enumerator *, void *);
    HRESULT (WINAPI *UnregisterEndpointNotificationCallback)(A53Enumerator *, void *);
} A53EnumeratorVtbl;
struct A53Enumerator {
    const A53EnumeratorVtbl *lpVtbl;
};

typedef struct A53Factory A53Factory;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(A53Factory *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(A53Factory *);
    ULONG   (WINAPI *Release)(A53Factory *);
    HRESULT (WINAPI *CreateInstance)(A53Factory *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(A53Factory *, BOOL);
} A53FactoryVtbl;
struct A53Factory {
    const A53FactoryVtbl *lpVtbl;
};

// Guest COM notification sink for #10/#11/#12.
typedef struct GuestNotifySink GuestNotifySink;
typedef struct {
    HRESULT (WINAPI *QueryInterface)(GuestNotifySink *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(GuestNotifySink *);
    ULONG   (WINAPI *Release)(GuestNotifySink *);
    HRESULT (WINAPI *OnNotification)(GuestNotifySink *, const BYTE *);
} GuestNotifySinkVtbl;

struct GuestNotifySink {
    const GuestNotifySinkVtbl *lpVtbl;
    LONG refs;
    DWORD calls;
    DWORD seen_size;
    DWORD seen_mask;
    uint64_t seen_pid;
    uint64_t seen_flags;
    DWORD seen_tag;
    LONG refs_during_cb;
};

static HRESULT WINAPI sink_qi(GuestNotifySink *self, const GUID *riid, void **out) {
    (void)self;
    (void)riid;
    if (out) *out = NULL;
    return E_NOINTERFACE;
}

static ULONG WINAPI sink_add_ref(GuestNotifySink *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI sink_release(GuestNotifySink *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI sink_on_notification(GuestNotifySink *self, const BYTE *pkt) {
    self->calls++;
    self->refs_during_cb = self->refs;
    memcpy(&self->seen_size, pkt + 0x00, 4);
    memcpy(&self->seen_mask, pkt + 0x04, 4);
    memcpy(&self->seen_pid, pkt + 0x08, 8);
    memcpy(&self->seen_flags, pkt + 0x10, 8);
    if (self->seen_size >= 0x1C) {
        memcpy(&self->seen_tag, pkt + 0x18, 4);
    }
    return S_OK;
}

static const GuestNotifySinkVtbl g_sink_vtbl = {
    sink_qi,
    sink_add_ref,
    sink_release,
    sink_on_notification,
};

typedef HRESULT (WINAPI *fn_ord4)(LPCWSTR, DWORD, A53PropStore **);
typedef HRESULT (WINAPI *fn_ord5)(A53Enumerator **);
typedef DWORD   (WINAPI *fn_ord7)(LPCWSTR);
typedef HRESULT (WINAPI *fn_ord8)(LPCWSTR, GUID *);
typedef DWORD   (WINAPI *fn_ord9)(LPCWSTR);
typedef HRESULT (WINAPI *fn_ord10)(DWORD, void *);
typedef HRESULT (WINAPI *fn_ord11)(void *);
typedef HRESULT (WINAPI *fn_ord12)(const BYTE *, DWORD);
typedef HRESULT (WINAPI *fn_ord16)(void);
typedef HRESULT (WINAPI *fn_dll_get_class_object)(const GUID *, const GUID *, void **);
typedef void    (WINAPI *fn_co_task_mem_free)(void *);
typedef HRESULT (WINAPI *fn_prop_variant_clear)(AUDIO53_PV *);
typedef HRESULT (WINAPI *fn_clsid_from_string)(LPCWSTR, GUID *);

static const GUID G_IID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID G_IID_IClassFactory = {
    0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID G_IID_IPropertyStore = {
    0x886D8EEBu, 0x8CF2u, 0x4446u, {0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99}};
static const GUID G_CLSID_MMDeviceEnumerator = {
    0xBCDE0395u, 0xE52Fu, 0x467Cu, {0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E}};
static const GUID G_IID_Bogus = {
    0xDEAD0001u, 0xBEEFu, 0x4242u, {0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08}};
static const AUDIO53_PKEY G_PKEY_AudioEndpoint_GUID = {
    {0x1DA5D803u, 0xD492u, 0x4EDDu, {0x8C, 0x23, 0xE0, 0xC0, 0xFF, 0xEE, 0x7F, 0x0E}}, 4u};

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE mmdev = LoadLibraryW(L"mmdevapi.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    CHECK(k32 != NULL && mmdev != NULL && ole32 != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(mmdev) && is_port_builtin(ole32));

    fn_ord4  pOrd4  = (fn_ord4)ORD(mmdev, 4);
    fn_ord5  pOrd5  = (fn_ord5)ORD(mmdev, 5);
    fn_ord7  pOrd7  = (fn_ord7)ORD(mmdev, 7);
    fn_ord8  pOrd8  = (fn_ord8)ORD(mmdev, 8);
    fn_ord9  pOrd9  = (fn_ord9)ORD(mmdev, 9);
    fn_ord10 pOrd10 = (fn_ord10)ORD(mmdev, 10);
    fn_ord11 pOrd11 = (fn_ord11)ORD(mmdev, 11);
    fn_ord12 pOrd12 = (fn_ord12)ORD(mmdev, 12);
    fn_ord16 pOrd16 = (fn_ord16)ORD(mmdev, 16);
    fn_dll_get_class_object pGetClassObj =
        (fn_dll_get_class_object)SYM(mmdev, DllGetClassObject);

    fn_co_task_mem_free   pCoTaskMemFree   = (fn_co_task_mem_free)SYM(ole32, CoTaskMemFree);
    fn_prop_variant_clear pPropVariantClear = (fn_prop_variant_clear)SYM(ole32, PropVariantClear);
    fn_clsid_from_string  pCLSIDFromString = (fn_clsid_from_string)SYM(ole32, CLSIDFromString);

    CHECK(pOrd4 && pOrd5 && pOrd7 && pOrd8 && pOrd9);
    CHECK(pOrd10 && pOrd11 && pOrd12 && pOrd16 && pGetClassObj);
    CHECK(pCoTaskMemFree && pPropVariantClear && pCLSIDFromString);

    void *impls[] = {
        (void *)pOrd4, (void *)pOrd5, (void *)pOrd7, (void *)pOrd8, (void *)pOrd9,
        (void *)pOrd10, (void *)pOrd11, (void *)pOrd12, (void *)pOrd16,
    };
    for (size_t i = 0; i < sizeof(impls) / sizeof(impls[0]); i++) {
        for (size_t j = i + 1; j < sizeof(impls) / sizeof(impls[0]); j++) {
            CHECK(impls[i] != impls[j]);
        }
    }

    // Withheld internal/undocumented ordinal stubs remain non-NULL & distinct from implemented exports.
    const WORD withheld[] = {2, 3, 6, 13, 14, 15};
    for (size_t i = 0; i < sizeof(withheld) / sizeof(withheld[0]); i++) {
        void *fp = ORD(mmdev, withheld[i]);
        CHECK(fp != NULL);
        for (size_t j = 0; j < sizeof(impls) / sizeof(impls[0]); j++) {
            CHECK(fp != impls[j]);
        }
    }

    // Allocate a two-page region: [RW | NOACCESS] plus a PAGE_READONLY page for boundary tests.
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    DWORD page_sz = si.dwPageSize ? si.dwPageSize : 4096u;
    BYTE *pair = (BYTE *)VirtualAlloc(NULL, (SIZE_T)page_sz * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, page_sz, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL && ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + page_sz, page_sz, PAGE_NOACCESS, &old_prot));
    memset(ro_page, 0xCC, page_sz);
    CHECK(VirtualProtect(ro_page, page_sz, PAGE_READONLY, &old_prot));
    BYTE *guard = pair + page_sz;

    // -----------------------------------------------------------------------
    // 1. #16 DllCanUnloadNow baseline + LockServer interaction
    // -----------------------------------------------------------------------
    CHECK(pOrd16() == S_OK);
    {
        A53Factory *fac = NULL;
        CHECK(pGetClassObj(&G_CLSID_MMDeviceEnumerator, &G_IID_IClassFactory, (void **)&fac) == S_OK);
        CHECK(fac != NULL);
        CHECK(fac->lpVtbl->LockServer(fac, TRUE) == S_OK);
        CHECK(pOrd16() == S_FALSE);
        CHECK(fac->lpVtbl->LockServer(fac, FALSE) == S_OK);
        CHECK(pOrd16() == S_OK);
        CHECK(fac->lpVtbl->Release(fac) == 0u);
    }

    // -----------------------------------------------------------------------
    // 2. #7 (endpoint type) & #9 (endpoint instance/subunit hex ID)
    // -----------------------------------------------------------------------
    {
        static const WCHAR id_ep[]  = L"{0.0.0.0000002a}.{11111111-2222-3333-4444-555555555555}";
        static const WCHAR id_sub[] = L"{3.0.0.00010005}.{aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee}";
        static const WCHAR id_dev[] = L"{2}.\\\\?\\hdaudio#func_01";
        BYTE odd_buf[160];

        memset(odd_buf, 0x77, sizeof(odd_buf));
        memcpy(odd_buf + 1, id_ep, sizeof(id_ep));
        CHECK(pOrd7((LPCWSTR)(const void *)(odd_buf + 1)) == 0u);
        CHECK(pOrd9((LPCWSTR)(const void *)(odd_buf + 1)) == 0x2Au);

        memset(odd_buf, 0x77, sizeof(odd_buf));
        memcpy(odd_buf + 3, id_sub, sizeof(id_sub));
        CHECK(pOrd7((LPCWSTR)(const void *)(odd_buf + 3)) == 3u);
        CHECK(pOrd9((LPCWSTR)(const void *)(odd_buf + 3)) == 0x10005u);

        CHECK(pOrd7(id_dev) == 2u);
        CHECK(pOrd9(id_dev) == 0u);

        // Null / empty / guard-page-truncated strings never fault.
        CHECK(pOrd7(NULL) == 0xFFFFFFFFu);
        CHECK(pOrd9(NULL) == 0u);
        CHECK(pOrd7(L"") == 0xFFFFFFFFu);
        CHECK(pOrd9(L"{0.0.") == 0u);

        // Only 2 bytes before guard page -> 4-byte read for id[0..2] fails safely.
        BYTE *tail2 = guard - 2;
        tail2[0] = '{';
        tail2[1] = 0;
        CHECK(pOrd7((LPCWSTR)(const void *)tail2) == 0xFFFFFFFFu);
        CHECK(pOrd9((LPCWSTR)(const void *)tail2) == 0u);
    }

    // -----------------------------------------------------------------------
    // 3. #5 (direct IMMDeviceEnumerator) & #8 (endpoint ID -> GUID)
    // -----------------------------------------------------------------------
    {
        CHECK(pOrd5(NULL) == E_POINTER);
        CHECK(pOrd5((A53Enumerator **)ro_page) == E_POINTER);

        BYTE enum_slot[10];
        memset(enum_slot, 0x5A, sizeof(enum_slot));
        CHECK(pOrd5((A53Enumerator **)(void *)(enum_slot + 1)) == S_OK);
        CHECK(enum_slot[0] == 0x5Au && enum_slot[9] == 0x5Au);
        A53Enumerator *en = NULL;
        memcpy(&en, enum_slot + 1, sizeof(en));
        CHECK(en != NULL);

        A53Device *dev = NULL;
        CHECK(en->lpVtbl->GetDefaultAudioEndpoint(en, 0u /* eRender */, 0u /* eConsole */, &dev) == S_OK);
        CHECK(dev != NULL);

        LPWSTR dev_id = NULL;
        CHECK(dev->lpVtbl->GetId(dev, &dev_id) == S_OK);
        CHECK(dev_id != NULL);
        CHECK(pOrd7(dev_id) == 0u);
        CHECK(pOrd9(dev_id) == 0u);

        // Cross-check #8 result against PKEY_AudioEndpoint_GUID from OpenPropertyStore.
        A53PropStore *ep_store = NULL;
        CHECK(dev->lpVtbl->OpenPropertyStore(dev, 0u /* STGM_READ */, &ep_store) == S_OK);
        CHECK(ep_store != NULL);
        AUDIO53_PV ep_pv;
        memset(&ep_pv, 0, sizeof(ep_pv));
        CHECK(ep_store->lpVtbl->GetValue(ep_store, &G_PKEY_AudioEndpoint_GUID, &ep_pv) == S_OK);
        CHECK(ep_pv.vt == A53_VT_LPWSTR && ep_pv.u.pwszVal != NULL);
        GUID expect_guid;
        memset(&expect_guid, 0, sizeof(expect_guid));
        CHECK(pCLSIDFromString(ep_pv.u.pwszVal, &expect_guid) == S_OK);
        CHECK(pPropVariantClear(&ep_pv) == S_OK);

        BYTE guid_slot[18];
        memset(guid_slot, 0xA5, sizeof(guid_slot));
        CHECK(pOrd8(dev_id, (GUID *)(void *)(guid_slot + 1)) == S_OK);
        CHECK(guid_slot[0] == 0xA5u && guid_slot[17] == 0xA5u);
        CHECK(memcmp(guid_slot + 1, &expect_guid, 16) == 0);

        // Negative checks for #8.
        CHECK(pOrd8(NULL, (GUID *)(void *)(guid_slot + 1)) == E_POINTER);
        CHECK(pOrd8(dev_id, NULL) == E_POINTER);
        CHECK(pOrd8(dev_id, (GUID *)ro_page) == E_POINTER);
        CHECK(pOrd8(L"{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}",
                    (GUID *)(void *)(guid_slot + 1)) == E_NOTFOUND);

        pCoTaskMemFree(dev_id);
        CHECK(ep_store->lpVtbl->Release(ep_store) == 0u);
        CHECK(dev->lpVtbl->Release(dev) == 0u);
        CHECK(en->lpVtbl->Release(en) == 0u);
    }

    // -----------------------------------------------------------------------
    // 4. #4 HKLM-backed IPropertyStore (endpoint property storage & access)
    // -----------------------------------------------------------------------
    {
        static const WCHAR subkey[] = L"Software\\PortFactoryGuest\\Audio53\\Props";
        CHECK(pOrd4(NULL, KEY_READ, NULL) == E_POINTER);
        CHECK(pOrd4(subkey, KEY_READ, (A53PropStore **)ro_page) == E_POINTER);
        CHECK(pOrd4(L"", KEY_READ | KEY_WRITE, (A53PropStore **)(void *)pair) == E_INVALIDARG);

        BYTE store_slot[10];
        memset(store_slot, 0x3C, sizeof(store_slot));
        CHECK(pOrd4(subkey, KEY_READ | KEY_WRITE, (A53PropStore **)(void *)(store_slot + 1)) == S_OK);
        CHECK(store_slot[0] == 0x3Cu && store_slot[9] == 0x3Cu);
        A53PropStore *rw = NULL;
        memcpy(&rw, store_slot + 1, sizeof(rw));
        CHECK(rw != NULL);
        CHECK(pOrd16() == S_FALSE);

        // QueryInterface for IUnknown and IPropertyStore; reject bogus IID and read-only out ptr.
        void *qi_out = NULL;
        CHECK(rw->lpVtbl->QueryInterface(rw, &G_IID_IUnknown, &qi_out) == S_OK && qi_out == (void *)rw);
        CHECK(rw->lpVtbl->Release(rw) == 1u);
        CHECK(rw->lpVtbl->QueryInterface(rw, &G_IID_IPropertyStore, &qi_out) == S_OK && qi_out == (void *)rw);
        CHECK(rw->lpVtbl->Release(rw) == 1u);
        CHECK(rw->lpVtbl->QueryInterface(rw, &G_IID_Bogus, &qi_out) == E_NOINTERFACE && qi_out == NULL);
        CHECK(rw->lpVtbl->QueryInterface(rw, &G_IID_IPropertyStore, (void **)ro_page) == E_POINTER);

        static const GUID fmt = {
            0x22334455u, 0x6677u, 0x8899u, {0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x10, 0x20}};
        AUDIO53_PKEY pk_u32   = {fmt, 1u};
        AUDIO53_PKEY pk_wstr  = {fmt, 2u};
        AUDIO53_PKEY pk_blob  = {fmt, 3u};
        AUDIO53_PKEY pk_guid  = {fmt, 4u};
        AUDIO53_PKEY pk_u64   = {fmt, 5u};
        AUDIO53_PKEY pk_ansi  = {fmt, 6u};
        AUDIO53_PKEY pk_multi = {fmt, 7u};
        AUDIO53_PKEY pk_miss  = {fmt, 99u};

        // VT_UI4
        AUDIO53_PV pv;
        memset(&pv, 0, sizeof(pv));
        pv.vt = A53_VT_UI4;
        pv.u.ulVal = 0x13572468u;
        CHECK(rw->lpVtbl->SetValue(rw, &pk_u32, &pv) == S_OK);

        // VT_LPWSTR (odd-aligned input string)
        static const WCHAR sample_w[] = L"Guest Endpoint Prop";
        BYTE odd_w[64];
        memcpy(odd_w + 1, sample_w, sizeof(sample_w));
        memset(&pv, 0, sizeof(pv));
        pv.vt = A53_VT_LPWSTR;
        pv.u.pwszVal = (LPWSTR)(void *)(odd_w + 1);
        CHECK(rw->lpVtbl->SetValue(rw, &pk_wstr, &pv) == S_OK);

        // VT_BLOB
        static const BYTE sample_blob[5] = {0x11, 0x22, 0x33, 0x44, 0x55};
        memset(&pv, 0, sizeof(pv));
        pv.vt = A53_VT_BLOB;
        pv.u.blob.cbSize = sizeof(sample_blob);
        pv.u.blob.pBlobData = (BYTE *)sample_blob;
        CHECK(rw->lpVtbl->SetValue(rw, &pk_blob, &pv) == S_OK);

        // VT_CLSID
        GUID sample_guid = {0xAABBCCDDu, 0x1122u, 0x3344u, {1, 2, 3, 4, 5, 6, 7, 8}};
        memset(&pv, 0, sizeof(pv));
        pv.vt = A53_VT_CLSID;
        pv.u.puuid = &sample_guid;
        CHECK(rw->lpVtbl->SetValue(rw, &pk_guid, &pv) == S_OK);

        // VT_UI8
        memset(&pv, 0, sizeof(pv));
        pv.vt = A53_VT_UI8;
        pv.u.uhVal = 0x1122334455667788ULL;
        CHECK(rw->lpVtbl->SetValue(rw, &pk_u64, &pv) == S_OK);

        // VT_LPSTR
        static char sample_a[] = "guest-ansi-val";
        memset(&pv, 0, sizeof(pv));
        pv.vt = A53_VT_LPSTR;
        pv.u.pszVal = sample_a;
        CHECK(rw->lpVtbl->SetValue(rw, &pk_ansi, &pv) == S_OK);

        // VT_VECTOR | VT_LPWSTR
        static WCHAR mw0[] = L"line-one";
        static WCHAR mw1[] = L"line-two";
        LPWSTR mw_arr[2] = {mw0, mw1};
        memset(&pv, 0, sizeof(pv));
        pv.vt = (WORD)(A53_VT_VECTOR | A53_VT_LPWSTR);
        pv.u.calpwstr.cElems = 2u;
        pv.u.calpwstr.pElems = mw_arr;
        CHECK(rw->lpVtbl->SetValue(rw, &pk_multi, &pv) == S_OK);

        CHECK(rw->lpVtbl->Commit(rw) == S_OK);

        // Open separate read-only store on same HKLM subkey and verify round-trip.
        A53PropStore *ro = NULL;
        CHECK(pOrd4(subkey, KEY_READ, &ro) == S_OK && ro != NULL);

        BYTE cnt_slot[6];
        memset(cnt_slot, 0x99, sizeof(cnt_slot));
        CHECK(ro->lpVtbl->GetCount(ro, (DWORD *)(void *)(cnt_slot + 1)) == S_OK);
        CHECK(cnt_slot[0] == 0x99u && cnt_slot[5] == 0x99u);
        DWORD cnt = 0;
        memcpy(&cnt, cnt_slot + 1, 4);
        CHECK(cnt == 7u);

        BYTE pkey_slot[22];
        memset(pkey_slot, 0x66, sizeof(pkey_slot));
        CHECK(ro->lpVtbl->GetAt(ro, 0u, (AUDIO53_PKEY *)(void *)(pkey_slot + 1)) == S_OK);
        CHECK(pkey_slot[0] == 0x66u && pkey_slot[21] == 0x66u);
        AUDIO53_PKEY first_key;
        memcpy(&first_key, pkey_slot + 1, sizeof(first_key));
        CHECK(memcmp(&first_key.fmtid, &fmt, 16) == 0);
        CHECK(ro->lpVtbl->GetAt(ro, cnt, &first_key) == E_INVALIDARG);

        AUDIO53_PV out_pv;
        memset(&out_pv, 0, sizeof(out_pv));
        CHECK(ro->lpVtbl->GetValue(ro, &pk_u32, &out_pv) == S_OK);
        CHECK(out_pv.vt == A53_VT_UI4 && out_pv.u.ulVal == 0x13572468u);

        CHECK(ro->lpVtbl->GetValue(ro, &pk_wstr, &out_pv) == S_OK);
        CHECK(out_pv.vt == A53_VT_LPWSTR && out_pv.u.pwszVal != NULL);
        CHECK(wcscmp(out_pv.u.pwszVal, sample_w) == 0);
        CHECK(pPropVariantClear(&out_pv) == S_OK);

        CHECK(ro->lpVtbl->GetValue(ro, &pk_blob, &out_pv) == S_OK);
        CHECK(out_pv.vt == A53_VT_BLOB && out_pv.u.blob.cbSize == sizeof(sample_blob));
        CHECK(memcmp(out_pv.u.blob.pBlobData, sample_blob, sizeof(sample_blob)) == 0);
        CHECK(pPropVariantClear(&out_pv) == S_OK);

        CHECK(ro->lpVtbl->GetValue(ro, &pk_guid, &out_pv) == S_OK);
        CHECK(out_pv.vt == A53_VT_CLSID && out_pv.u.puuid != NULL);
        CHECK(memcmp(out_pv.u.puuid, &sample_guid, 16) == 0);
        CHECK(pPropVariantClear(&out_pv) == S_OK);

        CHECK(ro->lpVtbl->GetValue(ro, &pk_u64, &out_pv) == S_OK);
        CHECK(out_pv.vt == A53_VT_UI8 && out_pv.u.uhVal == 0x1122334455667788ULL);

        CHECK(ro->lpVtbl->GetValue(ro, &pk_ansi, &out_pv) == S_OK);
        CHECK(out_pv.vt == A53_VT_LPSTR && out_pv.u.pszVal != NULL);
        CHECK(strcmp(out_pv.u.pszVal, sample_a) == 0);
        CHECK(pPropVariantClear(&out_pv) == S_OK);

        CHECK(ro->lpVtbl->GetValue(ro, &pk_multi, &out_pv) == S_OK);
        CHECK(out_pv.vt == (WORD)(A53_VT_VECTOR | A53_VT_LPWSTR));
        CHECK(out_pv.u.calpwstr.cElems == 2u && out_pv.u.calpwstr.pElems != NULL);
        CHECK(wcscmp(out_pv.u.calpwstr.pElems[0], L"line-one") == 0);
        CHECK(wcscmp(out_pv.u.calpwstr.pElems[1], L"line-two") == 0);
        CHECK(pPropVariantClear(&out_pv) == S_OK);

        // Absent key -> S_OK + VT_EMPTY.
        CHECK(ro->lpVtbl->GetValue(ro, &pk_miss, &out_pv) == S_OK);
        CHECK(out_pv.vt == A53_VT_EMPTY);

        // Read-only store rejects SetValue; unsupported VT fails on writable store.
        memset(&pv, 0, sizeof(pv));
        pv.vt = A53_VT_UI4;
        pv.u.ulVal = 1u;
        CHECK(ro->lpVtbl->SetValue(ro, &pk_u32, &pv) == E_ACCESSDENIED);

        pv.vt = 0x00FFu;
        CHECK(rw->lpVtbl->SetValue(rw, &pk_u32, &pv) == HR_UNSUPPORTED_TYPE);

        // Delete pk_u32 via VT_EMPTY -> disappears on read-back.
        memset(&pv, 0, sizeof(pv));
        pv.vt = A53_VT_EMPTY;
        CHECK(rw->lpVtbl->SetValue(rw, &pk_u32, &pv) == S_OK);
        CHECK(ro->lpVtbl->GetValue(ro, &pk_u32, &out_pv) == S_OK);
        CHECK(out_pv.vt == A53_VT_EMPTY);

        // Read-only output buffer rejected cleanly.
        CHECK(ro->lpVtbl->GetValue(ro, &pk_wstr, (AUDIO53_PV *)ro_page) == E_POINTER);

        CHECK(ro->lpVtbl->Release(ro) == 0u);
        CHECK(rw->lpVtbl->Release(rw) == 0u);
        CHECK(pOrd16() == S_OK);
    }

    // -----------------------------------------------------------------------
    // 5. #10 / #11 / #12 guest-local notification bus & callback validation
    // -----------------------------------------------------------------------
    {
        CHECK(pOrd10(1u, NULL) == E_POINTER);
        CHECK(pOrd11(NULL) == E_POINTER);

        // Non-executable data pointer in vtable slot 3 must be rejected.
        void *bad_vtbl[4] = {
            (void *)sink_qi,
            (void *)sink_add_ref,
            (void *)sink_release,
            (void *)pair, // RW data page, not executable code!
        };
        void *bad_obj = (void *)bad_vtbl;
        CHECK(pOrd10(1u, &bad_obj) == E_POINTER);

        GuestNotifySink sink_a;
        GuestNotifySink sink_b;
        memset(&sink_a, 0, sizeof(sink_a));
        memset(&sink_b, 0, sizeof(sink_b));
        sink_a.lpVtbl = &g_sink_vtbl;
        sink_a.refs = 1;
        sink_b.lpVtbl = &g_sink_vtbl;
        sink_b.refs = 1;

        CHECK(pOrd10(0x01u, &sink_a) == S_OK);
        CHECK(pOrd10(0x04u, &sink_b) == S_OK);
        CHECK(sink_a.refs == 2 && sink_b.refs == 2);
        CHECK(pOrd16() == S_FALSE);

        // Reject NULL, too-small (<0x18), and guard-page-truncated packets.
        CHECK(pOrd12(NULL, 0u) == E_POINTER);
        BYTE tiny_pkt[0x18];
        memset(tiny_pkt, 0, sizeof(tiny_pkt));
        DWORD bad_sz = 0x10u;
        memcpy(tiny_pkt, &bad_sz, 4);
        CHECK(pOrd12(tiny_pkt, 0u) == E_INVALIDARG);

        BYTE *trunc_pkt = guard - 0x10;
        DWORD full_sz = 0x20u;
        memcpy(trunc_pkt, &full_sz, 4);
        CHECK(pOrd12(trunc_pkt, 0u) == E_POINTER);

        // Odd-aligned valid 0x20-byte packet matching sink_a (mask 0x01) only.
        BYTE pkt_raw[0x24];
        memset(pkt_raw, 0, sizeof(pkt_raw));
        BYTE *pkt = pkt_raw + 1;
        DWORD pkt_sz = 0x20u;
        DWORD pkt_mask = 0x03u;
        DWORD pkt_tag = 0xCAFE1234u;
        memcpy(pkt + 0x00, &pkt_sz, 4);
        memcpy(pkt + 0x04, &pkt_mask, 4);
        memcpy(pkt + 0x18, &pkt_tag, 4);

        CHECK(pOrd12(pkt, 0x55u) == S_OK);
        CHECK(sink_a.calls == 1u);
        CHECK(sink_a.seen_size == 0x20u);
        CHECK(sink_a.seen_mask == 0x03u);
        CHECK(sink_a.seen_pid == (uint64_t)GetCurrentProcessId());
        CHECK(sink_a.seen_flags == 0x55u);
        CHECK(sink_a.seen_tag == 0xCAFE1234u);
        // The dispatch snapshot pins the registration and its existing COM reference.
        CHECK(sink_a.refs_during_cb == 2);
        CHECK(sink_a.refs == 2);
        CHECK(sink_b.calls == 0u);

        CHECK(pOrd11(&sink_a) == S_OK);
        CHECK(pOrd11(&sink_a) == E_NOTFOUND);
        CHECK(pOrd11(&sink_b) == S_OK);
        CHECK(sink_a.refs == 1 && sink_b.refs == 1);
        CHECK(pOrd16() == S_OK);
    }

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));
    CHECK(FreeLibrary(ole32));
    CHECK(FreeLibrary(mmdev));

    puts("PASS zero_audio53");
    return 0;
}
