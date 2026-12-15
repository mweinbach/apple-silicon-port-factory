// Dynamic Win64 guest checks for verified retail x64 propsys.dll ordinal #417
// (PSCreateItemStoresFromDelegate, RVA 0x2d4f0) direct provider branch only.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE         0x4000u
#define HR_UNEXPECTED       ((HRESULT)0x8000FFFFu)
#define HR_ACCESSDENIED     ((HRESULT)0x80070005u)

#define RAW_VT_EMPTY        0u
#define RAW_VT_UI8          21u

typedef struct {
    void *const *vt;
} ComIface;

typedef struct {
    uint16_t vt;
    uint16_t r1;
    uint16_t r2;
    uint16_t r3;
    union {
        uint64_t uhVal;
        LPWSTR pwszVal;
        struct { ULONG count; void *elements; } vector;
    } u;
} RawPropVariant;

typedef struct {
    GUID fmtid;
    DWORD pid;
} RawPropertyKey;

_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");
_Static_assert(sizeof(RawPropVariant) == 24, "Win64 PROPVARIANT size");
_Static_assert(sizeof(RawPropertyKey) == 20, "Win64 PROPERTYKEY size");

// Retail ordinal-only propsys.dll #417 signature (8 args, Win64 ABI).
typedef HRESULT (WINAPI *ord417_fn)(
    void *punkDelegate,
    DWORD gpsFlags,
    DWORD dwFlags,
    void *psfDesktop,
    void *psfParent,
    const void *pidlChild,
    const GUID *riid,
    void **ppv);

typedef HRESULT (WINAPI *co_init_ex_fn)(LPVOID, DWORD);
typedef void    (WINAPI *co_uninit_fn)(void);
typedef void    (WINAPI *cotask_free_fn)(LPVOID);
typedef HRESULT (WINAPI *pv_clear_fn)(RawPropVariant *);
typedef HRESULT (WINAPI *ps_create_mem_store_fn)(const GUID *, void **);
typedef HRESULT (WINAPI *init_pv_str_fn)(LPCWSTR, RawPropVariant *);
typedef HRESULT (WINAPI *init_pv_u64_fn)(ULONGLONG, RawPropVariant *);

typedef HRESULT (WINAPI *qi_fn)(void *, const GUID *, void **);
typedef ULONG   (WINAPI *release_fn)(void *);
typedef HRESULT (WINAPI *ps_get_count_fn)(void *, DWORD *);
typedef HRESULT (WINAPI *ps_get_val_fn)(void *, const RawPropertyKey *, RawPropVariant *);
typedef HRESULT (WINAPI *ps_set_val_fn)(void *, const RawPropertyKey *, const RawPropVariant *);
typedef HRESULT (WINAPI *caps_writable_fn)(void *, const RawPropertyKey *);
typedef HRESULT (WINAPI *classid_get_fn)(void *, LPWSTR *);

#define BIND(mod, name, type) \
    type p_##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p_##name != NULL)

static const GUID kIidUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidMarshal =
    { 0x00000003, 0x0000, 0x0000, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID kIidPropStore =
    { 0x886D8EEB, 0x8CF2, 0x4446, { 0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99 } };
static const GUID kIidNamedPropStore =
    { 0x71604B0F, 0x97B0, 0x4764, { 0x85, 0x77, 0x2F, 0x13, 0xE9, 0x8A, 0x14, 0x22 } };
static const GUID kIidPropProvider =
    { 0x44140B42, 0x9155, 0x4D7A, { 0xB9, 0x52, 0x55, 0x77, 0x9D, 0x77, 0x8B, 0x7B } };
static const GUID kIidPropStoreInit =
    { 0xF06A4B42, 0xCA85, 0x47FD, { 0xA3, 0x5C, 0xCC, 0x3C, 0x45, 0x89, 0x38, 0xDB } };
static const GUID kIidObjectProvider =
    { 0xA6087428, 0x3BE3, 0x4D73, { 0xB3, 0x08, 0x7C, 0x04, 0xA5, 0x40, 0xBF, 0x1A } };
static const GUID kIidPropStoreCaps =
    { 0xC8E2D566, 0x186E, 0x4D49, { 0xBF, 0x41, 0x69, 0x09, 0xEA, 0xD5, 0x6A, 0xCC } };
static const GUID kIidPropStoreDiag =
    { 0xCD0188D2, 0xAEC9, 0x4C3B, { 0x8B, 0x58, 0xB7, 0x9C, 0xE8, 0x00, 0xD0, 0xB6 } };
static const GUID kIidClassIdentity =
    { 0x37941AB6, 0xDADC, 0x47A5, { 0x8F, 0x42, 0x3F, 0x9E, 0xE5, 0x96, 0x62, 0x24 } };
static const GUID kIidInitDelegate =
    { 0x465A756D, 0x45AD, 0x4305, { 0x85, 0xFD, 0xD3, 0x32, 0x16, 0x50, 0xF3, 0xB7 } };
static const GUID kIidSetFileChangeSourceInfo =
    { 0x82DED34B, 0x5E4C, 0x48C8, { 0x8F, 0x58, 0xC5, 0x80, 0x64, 0xDB, 0x7F, 0x41 } };
static const GUID kIidBogus =
    { 0x99887766, 0x5544, 0x3322, { 0x11, 0x00, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF } };

static const RawPropertyKey kSize = {
    { 0xB725F130, 0x47EF, 0x101A, { 0xA5, 0xF1, 0x02, 0x60, 0x8C, 0x9E, 0xEB, 0xAC } },
    12u
};

static int guid_eq(const GUID *a, const GUID *b) {
    return memcmp(a, b, sizeof(GUID)) == 0;
}

static HRESULT com_qi(void *obj, const GUID *iid, void **out) {
    return ((qi_fn)((ComIface *)obj)->vt[0])(obj, iid, out);
}

static ULONG com_release(void *obj) {
    return ((release_fn)((ComIface *)obj)->vt[2])(obj);
}

static init_pv_u64_fn g_init_pv_u64 = NULL;
static ord417_fn g_ord417 = NULL;

typedef struct {
    void *const *vt;
    LONG refs;
    LONG qi_calls;
    HRESULT fail_qi_hr;
    BOOL return_null_store;
    BOOL return_bad_vtbl;
    void *protect_addr;
    DWORD protect_prot;
    BOOL protect_ok;
    BOOL reenter;
    HRESULT reenter_last_hr;
    ULONGLONG value;
} GuestDelegate;

static HRESULT WINAPI gd_qi(void *self, const GUID *riid, void **ppv) {
    GuestDelegate *gd = (GuestDelegate *)self;
    if (!ppv) {
        return E_POINTER;
    }
    *ppv = NULL;
    InterlockedIncrement(&gd->qi_calls);

    if (gd->protect_addr != NULL) {
        DWORD old_prot = 0;
        gd->protect_ok = VirtualProtect(gd->protect_addr, PAGE_STRIDE, gd->protect_prot, &old_prot);
    }

    if (gd->reenter && g_ord417 != NULL) {
        void *nested = NULL;
        HRESULT nhr = g_ord417(
            self, 0x0001u, 0u, NULL, NULL, NULL, &kIidPropProvider, &nested);
        gd->reenter_last_hr = nhr;
        if (nested != NULL) {
            com_release(nested);
        }
        return nhr;
    }

    if (FAILED(gd->fail_qi_hr)) {
        return gd->fail_qi_hr;
    }

    if (guid_eq(riid, &kIidUnknown) || guid_eq(riid, &kIidPropStore)) {
        if (gd->return_null_store) {
            return S_OK;
        }
        if (gd->return_bad_vtbl) {
            *ppv = (void *)(uintptr_t)0x1234u;
            return S_OK;
        }
        InterlockedIncrement(&gd->refs);
        *ppv = self;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI gd_addref(void *self) {
    GuestDelegate *gd = (GuestDelegate *)self;
    return (ULONG)InterlockedIncrement(&gd->refs);
}

static ULONG WINAPI gd_release(void *self) {
    GuestDelegate *gd = (GuestDelegate *)self;
    return (ULONG)InterlockedDecrement(&gd->refs);
}

static HRESULT WINAPI gd_get_count(void *self, DWORD *cprops) {
    (void)self;
    if (!cprops) {
        return E_POINTER;
    }
    *cprops = 1u;
    return S_OK;
}

static HRESULT WINAPI gd_get_at(void *self, DWORD idx, RawPropertyKey *pkey) {
    (void)self;
    if (!pkey) {
        return E_POINTER;
    }
    if (idx != 0u) {
        return E_INVALIDARG;
    }
    *pkey = kSize;
    return S_OK;
}

static HRESULT WINAPI gd_get_value(void *self, const RawPropertyKey *key, RawPropVariant *pv) {
    GuestDelegate *gd = (GuestDelegate *)self;
    (void)key;
    if (!pv || !g_init_pv_u64) {
        return E_POINTER;
    }
    return g_init_pv_u64(gd->value, pv);
}

static HRESULT WINAPI gd_set_value(void *self, const RawPropertyKey *key, const RawPropVariant *pv) {
    GuestDelegate *gd = (GuestDelegate *)self;
    (void)key;
    if (!pv || pv->vt != RAW_VT_UI8) {
        return E_INVALIDARG;
    }
    gd->value = pv->u.uhVal;
    return S_OK;
}

static HRESULT WINAPI gd_commit(void *self) {
    (void)self;
    return S_OK;
}

static void *const g_gd_vtbl[8] = {
    (void *)gd_qi,
    (void *)gd_addref,
    (void *)gd_release,
    (void *)gd_get_count,
    (void *)gd_get_at,
    (void *)gd_get_value,
    (void *)gd_set_value,
    (void *)gd_commit,
};

int main(void) {
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    HMODULE propsys = LoadLibraryA("propsys.dll");
    CHECK(ole32 != NULL && propsys != NULL);

    BIND(ole32, CoInitializeEx, co_init_ex_fn);
    BIND(ole32, CoUninitialize, co_uninit_fn);
    BIND(ole32, CoTaskMemFree, cotask_free_fn);
    BIND(ole32, PropVariantClear, pv_clear_fn);
    BIND(propsys, PSCreateMemoryPropertyStore, ps_create_mem_store_fn);
    BIND(propsys, InitPropVariantFromString, init_pv_str_fn);
    BIND(propsys, InitPropVariantFromUInt64, init_pv_u64_fn);
    g_init_pv_u64 = p_InitPropVariantFromUInt64;

    // Ordinal-only export check: #417 resolves by ordinal only, never by "#417" or name.
    ord417_fn p417 = (ord417_fn)(void *)GetProcAddress(propsys, MAKEINTRESOURCEA(417));
    CHECK(p417 != NULL);
    CHECK(GetProcAddress(propsys, "#417") == NULL);
    CHECK(GetProcAddress(propsys, "PSCreateItemStoresFromDelegate") == NULL);
    g_ord417 = p417;

    CHECK(SUCCEEDED(p_CoInitializeEx(NULL, 0u)));

    // 16 KiB RW + 16 KiB PAGE_NOACCESS guard page pairs and a 16 KiB PAGE_READONLY page.
    uint8_t *riid_pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *out_pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(riid_pair != NULL && out_pair != NULL && ro_page != NULL);

    DWORD old_prot = 0;
    uint8_t *riid_guard = riid_pair + PAGE_STRIDE;
    uint8_t *out_guard = out_pair + PAGE_STRIDE;
    CHECK(VirtualProtect(riid_guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(out_guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    GuestDelegate gd;
    memset(&gd, 0, sizeof(gd));
    gd.vt = g_gd_vtbl;
    gd.refs = 1;
    gd.value = 4242ULL;

    // 1. Positive direct-branch flag matrix: (gpsFlags & 0x1507) && !(gpsFlags & 0x40000000).
    // Verify dwFlags, psfDesktop, psfParent, pidlChild are ignored (even PAGE_NOACCESS sentinels).
    static const DWORD kDirectFlags[] = {
        0x00000001u, 0x00000002u, 0x00000004u,
        0x00000100u, 0x00000400u, 0x00001000u,
        0x00001507u, 0x00000009u, 0x80000001u, 0xBFFFFFFFu,
    };
    for (size_t i = 0; i < sizeof(kDirectFlags) / sizeof(kDirectFlags[0]); ++i) {
        void *prov = (void *)(uintptr_t)0xDEADu;
        HRESULT hr = p417(
            &gd,
            kDirectFlags[i],
            0xCAFEBABEu,
            riid_guard,
            riid_guard,
            riid_guard,
            &kIidPropProvider,
            &prov);
        CHECK(hr == S_OK && prov != NULL);
        CHECK(gd.refs == 2);
        CHECK(com_release(prov) == 0u);
        CHECK(gd.refs == 1);
    }

    // 2. All 12 supported IIDs (QITAB + FTM IMarshal), canonical IUnknown, GetClassIdentity.
    static const GUID *const kSupportedIids[] = {
        &kIidUnknown,
        &kIidPropStore,
        &kIidPropProvider,
        &kIidNamedPropStore,
        &kIidPropStoreInit,
        &kIidObjectProvider,
        &kIidPropStoreCaps,
        &kIidPropStoreDiag,
        &kIidClassIdentity,
        &kIidInitDelegate,
        &kIidSetFileChangeSourceInfo,
        &kIidMarshal,
    };
    for (size_t i = 0; i < sizeof(kSupportedIids) / sizeof(kSupportedIids[0]); ++i) {
        void *obj = NULL;
        CHECK(p417(&gd, 0x0001u, 0u, NULL, NULL, NULL, kSupportedIids[i], &obj) == S_OK);
        CHECK(obj != NULL && gd.refs == 2);

        void *u1 = NULL;
        void *cid = NULL;
        void *u2 = NULL;
        CHECK(com_qi(obj, &kIidUnknown, &u1) == S_OK && u1 != NULL);
        CHECK(com_qi(obj, &kIidClassIdentity, &cid) == S_OK && cid != NULL);
        CHECK(com_qi(cid, &kIidUnknown, &u2) == S_OK && u2 == u1);

        LPWSTR id_str = NULL;
        CHECK(((classid_get_fn)((ComIface *)cid)->vt[3])(cid, &id_str) == S_OK);
        CHECK(id_str != NULL && wcscmp(id_str, L"PropertyProvider") == 0);
        p_CoTaskMemFree(id_str);

        com_release(u2);
        com_release(cid);
        com_release(u1);
        CHECK(com_release(obj) == 0u);
        CHECK(gd.refs == 1);
    }

    // 3. Functional round-trip over PSCreateMemoryPropertyStore (SetValue coercion + GetValue + Caps).
    {
        void *mem_store = NULL;
        CHECK(p_PSCreateMemoryPropertyStore(&kIidPropStore, &mem_store) == S_OK && mem_store != NULL);

        void *prov = NULL;
        CHECK(p417(mem_store, 0x0002u, 0u, NULL, NULL, NULL, &kIidPropProvider, &prov) == S_OK);
        CHECK(prov != NULL);

        RawPropVariant pv_in;
        memset(&pv_in, 0, sizeof(pv_in));
        CHECK(p_InitPropVariantFromString(L"8192", &pv_in) == S_OK);
        CHECK(((ps_set_val_fn)((ComIface *)prov)->vt[6])(prov, &kSize, &pv_in) == S_OK);
        p_PropVariantClear(&pv_in);

        RawPropVariant pv_out;
        memset(&pv_out, 0, sizeof(pv_out));
        CHECK(((ps_get_val_fn)((ComIface *)prov)->vt[5])(prov, &kSize, &pv_out) == S_OK);
        CHECK(pv_out.vt == RAW_VT_UI8 && pv_out.u.uhVal == 8192ULL);
        p_PropVariantClear(&pv_out);

        DWORD cnt = 0;
        CHECK(((ps_get_count_fn)((ComIface *)prov)->vt[3])(prov, &cnt) == S_OK && cnt == 1u);

        void *caps = NULL;
        CHECK(com_qi(prov, &kIidPropStoreCaps, &caps) == S_OK && caps != NULL);
        CHECK(((caps_writable_fn)((ComIface *)caps)->vt[3])(caps, &kSize) == S_OK);

        com_release(caps);
        CHECK(com_release(prov) == 0u);
        CHECK(com_release(mem_store) == 0u);
    }

    // 4. Withheld fallback flags -> E_NOTIMPL, *ppv zeroed, delegate QI never called.
    static const DWORD kWithheldFlags[] = {
        0x00000000u, 0x00000008u, 0x00000010u, 0x00000020u,
        0x00000040u, 0x00000080u, 0x00000200u, 0x00000800u,
        0x00002000u, 0x80000000u, 0x40000000u, 0x40000001u,
        0x40000002u, 0x40000004u, 0x40000100u, 0x40000400u,
        0x40001000u, 0x40001507u, 0xFFFFFFFFu,
    };
    gd.qi_calls = 0;
    for (size_t i = 0; i < sizeof(kWithheldFlags) / sizeof(kWithheldFlags[0]); ++i) {
        void *out = (void *)(uintptr_t)0xBEEFu;
        HRESULT hr = p417(
            &gd,
            kWithheldFlags[i],
            0u,
            riid_guard,
            riid_guard,
            riid_guard,
            (const GUID *)riid_guard,
            &out);
        CHECK(hr == E_NOTIMPL && out == NULL);
    }
    CHECK(gd.qi_calls == 0);

    // 5. Null delegate in direct branch -> E_UNEXPECTED even with NULL or PAGE_NOACCESS riid.
    {
        const GUID *bad_riids[3] = { NULL, (const GUID *)riid_guard, &kIidPropProvider };
        for (size_t i = 0; i < 3; ++i) {
            void *out = (void *)(uintptr_t)0x1111u;
            CHECK(p417(NULL, 0x0001u, 0u, NULL, NULL, NULL, bad_riids[i], &out) == HR_UNEXPECTED);
            CHECK(out == NULL);
        }
    }

    // 6. Bogus IID, delegate QI errors, malformed delegate outputs, invalid punkDelegate.
    {
        void *out = (void *)(uintptr_t)0x2222u;
        CHECK(p417(&gd, 0x0001u, 0u, NULL, NULL, NULL, &kIidBogus, &out) == E_NOINTERFACE);
        CHECK(out == NULL && gd.refs == 1);

        gd.fail_qi_hr = HR_ACCESSDENIED;
        out = (void *)(uintptr_t)0x2222u;
        CHECK(p417(&gd, 0x0004u, 0u, NULL, NULL, NULL, &kIidPropProvider, &out) == HR_ACCESSDENIED);
        CHECK(out == NULL && gd.refs == 1);
        gd.fail_qi_hr = S_OK;

        gd.return_null_store = TRUE;
        out = (void *)(uintptr_t)0x2222u;
        CHECK(p417(&gd, 0x0100u, 0u, NULL, NULL, NULL, &kIidPropProvider, &out) == E_NOINTERFACE);
        CHECK(out == NULL && gd.refs == 1);
        gd.return_null_store = FALSE;

        gd.return_bad_vtbl = TRUE;
        out = (void *)(uintptr_t)0x2222u;
        CHECK(p417(&gd, 0x0400u, 0u, NULL, NULL, NULL, &kIidPropProvider, &out) == E_NOINTERFACE);
        CHECK(out == NULL && gd.refs == 1);
        gd.return_bad_vtbl = FALSE;

        out = (void *)(uintptr_t)0x2222u;
        CHECK(p417((void *)(uintptr_t)0x1234u, 0x1000u, 0u, NULL, NULL, NULL, &kIidPropProvider, &out) == E_INVALIDARG);
        CHECK(out == NULL);

        out = (void *)(uintptr_t)0x2222u;
        CHECK(p417(riid_guard, 0x1000u, 0u, NULL, NULL, NULL, &kIidPropProvider, &out) == E_INVALIDARG);
        CHECK(out == NULL);
    }

    // 7. 16 KiB guard-page boundary & unaligned pointer checks.
    {
        gd.qi_calls = 0;
        void **bad_ppvs[6] = {
            NULL,
            (void **)(uintptr_t)0x100u,
            (void **)out_guard,
            (void **)(out_guard - 7u),
            (void **)(out_guard - 1u),
            (void **)ro_page,
        };
        for (size_t i = 0; i < 6; ++i) {
            CHECK(p417(&gd, 0x0001u, 0u, NULL, NULL, NULL, &kIidPropProvider, bad_ppvs[i]) == E_POINTER);
            CHECK(p417(&gd, 0x0000u, 0u, NULL, NULL, NULL, &kIidPropProvider, bad_ppvs[i]) == E_POINTER);
        }
        CHECK(gd.qi_calls == 0);

        const GUID *bad_riids[4] = {
            NULL,
            (const GUID *)riid_guard,
            (const GUID *)(riid_guard - 15u),
            (const GUID *)(riid_guard - 1u),
        };
        for (size_t i = 0; i < 4; ++i) {
            void *out = (void *)(uintptr_t)0x3333u;
            CHECK(p417(&gd, 0x0001u, 0u, NULL, NULL, NULL, bad_riids[i], &out) == E_INVALIDARG);
            CHECK(out == NULL);
        }
        CHECK(gd.qi_calls == 0);

        // Exact-fit riid at riid_guard - 16 and exact-fit ppv at out_guard - 8.
        uint8_t *exact_riid = riid_guard - 16u;
        uint8_t *exact_ppv = out_guard - 8u;
        memcpy(exact_riid, &kIidPropProvider, sizeof(GUID));
        CHECK(p417(&gd, 0x0001u, 0u, NULL, NULL, NULL, (const GUID *)exact_riid, (void **)exact_ppv) == S_OK);
        void *exact_obj = NULL;
        memcpy(&exact_obj, exact_ppv, sizeof(exact_obj));
        CHECK(exact_obj != NULL && gd.refs == 2);
        CHECK(com_release(exact_obj) == 0u);
        CHECK(gd.refs == 1);

        // Unaligned riid (+1) and unaligned ppv (+35).
        uint8_t *unaligned_riid = riid_pair + 1u;
        uint8_t *unaligned_ppv = out_pair + 35u;
        memcpy(unaligned_riid, &kIidPropProvider, sizeof(GUID));
        CHECK(p417(&gd, 0x1507u, 0u, NULL, NULL, NULL, (const GUID *)unaligned_riid, (void **)unaligned_ppv) == S_OK);
        void *unaligned_obj = NULL;
        memcpy(&unaligned_obj, unaligned_ppv, sizeof(unaligned_obj));
        CHECK(unaligned_obj != NULL && gd.refs == 2);
        CHECK(com_release(unaligned_obj) == 0u);
        CHECK(gd.refs == 1);
    }

    // 8. Callback output revalidation (hostile delegate changes ppv page protection mid-QI).
    {
        static const DWORD kProts[2] = { PAGE_READONLY, PAGE_NOACCESS };
        for (size_t i = 0; i < 2; ++i) {
            uint8_t *cb_page = (uint8_t *)VirtualAlloc(
                NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            CHECK(cb_page != NULL);
            gd.protect_addr = cb_page;
            gd.protect_prot = kProts[i];
            gd.protect_ok = FALSE;

            HRESULT hr = p417(&gd, 0x0001u, 0u, NULL, NULL, NULL, &kIidPropProvider, (void **)cb_page);
            gd.protect_addr = NULL;
            CHECK(gd.protect_ok);
            CHECK(hr == E_POINTER);
            CHECK(gd.refs == 1);

            CHECK(VirtualProtect(cb_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
            CHECK(VirtualFree(cb_page, 0u, MEM_RELEASE));
        }
    }

    // 9. Re-entrant delegate recursively calling #417 terminates cleanly at depth cap.
    {
        gd.reenter = TRUE;
        gd.reenter_last_hr = S_OK;
        void *out = (void *)(uintptr_t)0x4444u;
        CHECK(p417(&gd, 0x0001u, 0u, NULL, NULL, NULL, &kIidPropProvider, &out) == E_FAIL);
        CHECK(out == NULL);
        CHECK(gd.reenter_last_hr == E_FAIL);
        CHECK(gd.refs == 1);
        gd.reenter = FALSE;
    }

    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(out_pair, 0u, MEM_RELEASE));
    CHECK(VirtualFree(riid_pair, 0u, MEM_RELEASE));

    p_CoUninitialize();
    puts("PASS zero_props315");
    return 0;
}
