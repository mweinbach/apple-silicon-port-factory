// Dynamic Win64 guest test for retail combase.dll guest-local helpers:
// CoGetApartmentID, InternalIsApartmentInitialized, CoGetProcessIdentifier,
// FreePropVariantArrayWorker, InternalCCFreeUnused, GetFuncDescs,
// ReleaseFuncDescs, NdrpFindInterface.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oaidl.h>
#include <propidl.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

typedef HRESULT (WINAPI *co_get_apt_id_fn)(int, DWORD *);
typedef BOOL (WINAPI *is_apt_init_fn)(void);
typedef HRESULT (WINAPI *co_get_proc_id_fn)(GUID *);
typedef HRESULT (WINAPI *free_pv_worker_fn)(ULONG, PROPVARIANT *, BOOL);
typedef HRESULT (WINAPI *cc_free_unused_fn)(DWORD);
typedef HRESULT (WINAPI *get_func_descs_fn)(void *, void *);
typedef HRESULT (WINAPI *release_func_descs_fn)(USHORT, void *);
typedef BOOL (WINAPI *ndrp_find_iface_fn)(const void *const *, const GUID *, const void **, LONG *);

typedef HRESULT (WINAPI *co_init_ex_fn)(LPVOID, DWORD);
typedef void (WINAPI *co_uninit_fn)(void);
typedef HRESULT (WINAPI *co_inc_mta_fn)(void **);
typedef HRESULT (WINAPI *co_dec_mta_fn)(void *);
typedef LPVOID (WINAPI *co_alloc_fn)(SIZE_T);
typedef void (WINAPI *co_free_fn)(LPVOID);

typedef struct {
    FUNCDESC *pFuncDesc;
    void *pTypeInfo;
} TestMethodInfo;

typedef struct {
    void *pStublessProxyInfo;
    const GUID *piid;
} TestProxyHdr;

typedef struct {
    const GUID *piid;
} TestStubHdr;

typedef struct {
    const void *const *pProxyVtblList;
    const void *const *pStubVtblList;
    const void *pNamesArray;
    const void *pDelegatedIIDs;
    void *pIIDLookupRtn;
    USHORT TableSize;
    USHORT TableVersion;
    const void *pAsyncIIDLookup;
    LONG_PTR Filler2;
    LONG_PTR Filler3;
    LONG_PTR Filler4;
} TestProxyFileInfo;

_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");
_Static_assert(sizeof(PROPVARIANT) == 24, "Win64 PROPVARIANT size");
_Static_assert(sizeof(VERSIONEDSTREAM) == 24, "Win64 VERSIONEDSTREAM size");
_Static_assert(offsetof(VERSIONEDSTREAM, pStream) == 16, "VERSIONEDSTREAM.pStream offset");
_Static_assert(offsetof(TYPEATTR, cFuncs) == 0x30, "TYPEATTR.cFuncs offset");
_Static_assert(offsetof(TYPEATTR, cImplTypes) == 0x34, "TYPEATTR.cImplTypes offset");
_Static_assert(offsetof(FUNCDESC, oVft) == 0x28, "FUNCDESC.oVft offset");
_Static_assert(sizeof(TestMethodInfo) == 16, "MethodInfo size");
_Static_assert(offsetof(TestProxyFileInfo, pIIDLookupRtn) == 0x20, "ProxyFileInfo.pIIDLookupRtn");
_Static_assert(offsetof(TestProxyFileInfo, TableSize) == 0x28, "ProxyFileInfo.TableSize");
_Static_assert(offsetof(TestProxyFileInfo, TableVersion) == 0x2a, "ProxyFileInfo.TableVersion");

static const GUID G_IID_IUNKNOWN = {
    0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_BASE = {
    0x11111111, 0x2222, 0x3333, { 0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x01 }
};
static const GUID G_IID_DERIV = {
    0x11111111, 0x2222, 0x3333, { 0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x02 }
};
static const GUID G_IID_LINEAR = {
    0xbbbb0000, 0x0000, 0x0000, { 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01 }
};
static const GUID G_IID_CUSTOM = {
    0xaaaa0000, 0x0000, 0x0000, { 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x99 }
};
static const GUID G_IID_MISSING = {
    0xffffffff, 0xffff, 0xffff, { 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff }
};

/* --- Globals for thread tests --- */
static co_get_apt_id_fn g_pCoGetApartmentID = NULL;
static is_apt_init_fn g_pInternalIsApartmentInitialized = NULL;
static co_get_proc_id_fn g_pCoGetProcessIdentifier = NULL;
static co_init_ex_fn g_pCoInitializeEx = NULL;
static co_uninit_fn g_pCoUninitialize = NULL;

typedef struct {
    GUID guid;
    HRESULT hr;
} ProcIdThreadCtx;

static DWORD WINAPI proc_id_thread(LPVOID param) {
    ProcIdThreadCtx *ctx = (ProcIdThreadCtx *)param;
    memset(&ctx->guid, 0, sizeof(ctx->guid));
    ctx->hr = g_pCoGetProcessIdentifier(&ctx->guid);
    return 0;
}

typedef struct {
    BOOL init_before;
    HRESULT hr_before;
    DWORD id_before;
    BOOL init_after;
    HRESULT hr_after;
    DWORD id_after;
    BOOL init_post_uninit;
    DWORD coinit_flags;
} AptThreadCtx;

static DWORD WINAPI apt_worker_thread(LPVOID param) {
    AptThreadCtx *ctx = (AptThreadCtx *)param;
    ctx->init_before = g_pInternalIsApartmentInitialized();
    ctx->id_before = 0x11223344u;
    ctx->hr_before = g_pCoGetApartmentID(-1, &ctx->id_before);

    HRESULT hr = g_pCoInitializeEx(NULL, ctx->coinit_flags);
    if (FAILED(hr)) {
        ctx->hr_after = hr;
        return 1;
    }
    ctx->init_after = g_pInternalIsApartmentInitialized();
    ctx->id_after = 0;
    ctx->hr_after = g_pCoGetApartmentID(-1, &ctx->id_after);

    g_pCoUninitialize();
    ctx->init_post_uninit = g_pInternalIsApartmentInitialized();
    return 0;
}

/* --- Minimal COM IUnknown mock for FreePropVariantArrayWorker --- */
typedef struct {
    void **vtbl;
    LONG refs;
    LONG releases;
} MockUnk;

static HRESULT WINAPI mock_unk_qi(void *self, const GUID *riid, void **ppv) {
    (void)riid;
    if (!ppv) return E_POINTER;
    *ppv = self;
    ((MockUnk *)self)->refs++;
    return S_OK;
}

static ULONG WINAPI mock_unk_addref(void *self) {
    return (ULONG)(++((MockUnk *)self)->refs);
}

static ULONG WINAPI mock_unk_release(void *self) {
    MockUnk *u = (MockUnk *)self;
    u->releases++;
    return (ULONG)(--u->refs);
}

static void *g_mock_unk_vtbl[3] = {
    (void *)mock_unk_qi,
    (void *)mock_unk_addref,
    (void *)mock_unk_release,
};

/* --- Minimal ITypeInfo mock for GetFuncDescs / ReleaseFuncDescs --- */
typedef struct MockTypeInfo {
    void **vtbl;
    LONG refs;
    struct MockTypeInfo *base;
    TYPEATTR attr;
    FUNCDESC fd;
    LONG attr_outstanding;
    LONG fd_outstanding;
} MockTypeInfo;

static HRESULT WINAPI ti_qi(void *self, const GUID *riid, void **ppv) {
    (void)self;
    (void)riid;
    if (ppv) *ppv = NULL;
    return E_NOINTERFACE;
}

static ULONG WINAPI ti_addref(void *self) {
    return (ULONG)(++((MockTypeInfo *)self)->refs);
}

static ULONG WINAPI ti_release(void *self) {
    return (ULONG)(--((MockTypeInfo *)self)->refs);
}

static HRESULT WINAPI ti_get_type_attr(void *self, TYPEATTR **pp) {
    MockTypeInfo *ti = (MockTypeInfo *)self;
    ti->attr_outstanding++;
    *pp = &ti->attr;
    return S_OK;
}

static HRESULT WINAPI ti_get_func_desc(void *self, UINT idx, FUNCDESC **pp) {
    MockTypeInfo *ti = (MockTypeInfo *)self;
    if (idx != 0) return E_INVALIDARG;
    ti->fd_outstanding++;
    *pp = &ti->fd;
    return S_OK;
}

static HRESULT WINAPI ti_get_ref_type_of_impl(void *self, UINT idx, HREFTYPE *out) {
    (void)self;
    if (idx != 0) return E_INVALIDARG;
    *out = 0x55u;
    return S_OK;
}

static HRESULT WINAPI ti_get_ref_type_info(void *self, HREFTYPE ref, void **out) {
    MockTypeInfo *ti = (MockTypeInfo *)self;
    if (ref != 0x55u || !ti->base) return E_INVALIDARG;
    ti->base->refs++;
    *out = ti->base;
    return S_OK;
}

static void WINAPI ti_release_type_attr(void *self, TYPEATTR *attr) {
    (void)attr;
    ((MockTypeInfo *)self)->attr_outstanding--;
}

static void WINAPI ti_release_func_desc(void *self, FUNCDESC *fd) {
    (void)fd;
    ((MockTypeInfo *)self)->fd_outstanding--;
}

static void *g_ti_vtbl[21] = {
    (void *)ti_qi,                  /* 0: QueryInterface */
    (void *)ti_addref,              /* 1: AddRef */
    (void *)ti_release,             /* 2: Release */
    (void *)ti_get_type_attr,       /* 3: GetTypeAttr */
    NULL,                           /* 4: GetTypeComp */
    (void *)ti_get_func_desc,       /* 5: GetFuncDesc */
    NULL,                           /* 6: GetVarDesc */
    NULL,                           /* 7: GetNames */
    (void *)ti_get_ref_type_of_impl,/* 8: GetRefTypeOfImplType */
    NULL,                           /* 9: GetImplTypeFlags */
    NULL,                           /* 10: GetIDsOfNames */
    NULL,                           /* 11: Invoke */
    NULL,                           /* 12: GetDocumentation */
    NULL,                           /* 13: GetDllEntry */
    (void *)ti_get_ref_type_info,   /* 14: GetRefTypeInfo */
    NULL,                           /* 15: AddressOfMember */
    NULL,                           /* 16: CreateInstance */
    NULL,                           /* 17: GetMops */
    NULL,                           /* 18: GetContainingTypeLib */
    (void *)ti_release_type_attr,   /* 19: ReleaseTypeAttr */
    (void *)ti_release_func_desc,   /* 20: ReleaseFuncDesc */
};

/* --- Custom PIIDLookup callback for NdrpFindInterface --- */
static int __cdecl guest_iid_lookup(const GUID *riid, int *index) {
    if (riid && memcmp(riid, &G_IID_CUSTOM, sizeof(GUID)) == 0) {
        *index = 9;
        return 1;
    }
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE combase = LoadLibraryA("combase.dll");
    CHECK(k32 != NULL && combase != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(combase));

    g_pCoGetApartmentID = (co_get_apt_id_fn)(void *)GetProcAddress(combase, "CoGetApartmentID");
    g_pInternalIsApartmentInitialized =
        (is_apt_init_fn)(void *)GetProcAddress(combase, "InternalIsApartmentInitialized");
    g_pCoGetProcessIdentifier =
        (co_get_proc_id_fn)(void *)GetProcAddress(combase, "CoGetProcessIdentifier");
    free_pv_worker_fn pFreePropVariantArrayWorker =
        (free_pv_worker_fn)(void *)GetProcAddress(combase, "FreePropVariantArrayWorker");
    cc_free_unused_fn pInternalCCFreeUnused =
        (cc_free_unused_fn)(void *)GetProcAddress(combase, "InternalCCFreeUnused");
    get_func_descs_fn pGetFuncDescs =
        (get_func_descs_fn)(void *)GetProcAddress(combase, "GetFuncDescs");
    release_func_descs_fn pReleaseFuncDescs =
        (release_func_descs_fn)(void *)GetProcAddress(combase, "ReleaseFuncDescs");
    ndrp_find_iface_fn pNdrpFindInterface =
        (ndrp_find_iface_fn)(void *)GetProcAddress(combase, "NdrpFindInterface");

    g_pCoInitializeEx = (co_init_ex_fn)(void *)GetProcAddress(combase, "CoInitializeEx");
    g_pCoUninitialize = (co_uninit_fn)(void *)GetProcAddress(combase, "CoUninitialize");
    co_inc_mta_fn pCoIncrementMTAUsage =
        (co_inc_mta_fn)(void *)GetProcAddress(combase, "CoIncrementMTAUsage");
    co_dec_mta_fn pCoDecrementMTAUsage =
        (co_dec_mta_fn)(void *)GetProcAddress(combase, "CoDecrementMTAUsage");
    co_alloc_fn pCoTaskMemAlloc =
        (co_alloc_fn)(void *)GetProcAddress(combase, "CoTaskMemAlloc");
    co_free_fn pCoTaskMemFree =
        (co_free_fn)(void *)GetProcAddress(combase, "CoTaskMemFree");

    CHECK(g_pCoGetApartmentID && g_pInternalIsApartmentInitialized && g_pCoGetProcessIdentifier);
    CHECK(pFreePropVariantArrayWorker && pInternalCCFreeUnused);
    CHECK(pGetFuncDescs && pReleaseFuncDescs && pNdrpFindInterface);
    CHECK(g_pCoInitializeEx && g_pCoUninitialize);
    CHECK(pCoIncrementMTAUsage && pCoDecrementMTAUsage && pCoTaskMemAlloc && pCoTaskMemFree);

    /* 1. CoGetProcessIdentifier: validation, unaligned write, cross-thread stability. */
    {
        CHECK(g_pCoGetProcessIdentifier(NULL) == E_INVALIDARG);
        CHECK(g_pCoGetProcessIdentifier((GUID *)(uintptr_t)0x1000u) == E_INVALIDARG);

        BYTE raw[18];
        memset(raw, 0x3C, sizeof(raw));
        CHECK(g_pCoGetProcessIdentifier((GUID *)(void *)(raw + 1)) == S_OK);
        CHECK(raw[0] == 0x3C && raw[17] == 0x3C);

        GUID first;
        GUID zero;
        memset(&zero, 0, sizeof(zero));
        memcpy(&first, raw + 1, sizeof(first));
        CHECK(memcmp(&first, &zero, sizeof(GUID)) != 0);

        GUID second;
        memset(&second, 0, sizeof(second));
        CHECK(g_pCoGetProcessIdentifier(&second) == S_OK);
        CHECK(memcmp(&first, &second, sizeof(GUID)) == 0);

        ProcIdThreadCtx tctx;
        memset(&tctx, 0, sizeof(tctx));
        HANDLE th = CreateThread(NULL, 0, proc_id_thread, &tctx, 0, NULL);
        CHECK(th != NULL);
        CHECK(WaitForSingleObject(th, 5000) == WAIT_OBJECT_0);
        CloseHandle(th);
        CHECK(tctx.hr == S_OK);
        CHECK(memcmp(&first, &tctx.guid, sizeof(GUID)) == 0);
    }

    /* 2. InternalIsApartmentInitialized & CoGetApartmentID: STA, isolation, MTA, implicit MTA. */
    {
        BYTE raw[6];
        memset(raw, 0xA5, sizeof(raw));
        DWORD sentinel = 0xDEADBEEFu;
        memcpy(raw + 1, &sentinel, sizeof(sentinel));

        CHECK(g_pInternalIsApartmentInitialized() == FALSE);
        CHECK(g_pCoGetApartmentID(-1, NULL) == E_INVALIDARG);
        CHECK(g_pCoGetApartmentID(1, NULL) == E_INVALIDARG);
        CHECK(g_pCoGetApartmentID(-1, (DWORD *)(uintptr_t)0x1000u) == E_INVALIDARG);
        CHECK(g_pCoGetApartmentID(0, (DWORD *)(void *)(raw + 1)) == E_INVALIDARG);
        CHECK(g_pCoGetApartmentID(1, (DWORD *)(void *)(raw + 1)) == E_NOTIMPL);
        CHECK(g_pCoGetApartmentID(2, (DWORD *)(void *)(raw + 1)) == E_NOTIMPL);
        CHECK(g_pCoGetApartmentID(3, (DWORD *)(void *)(raw + 1)) == E_NOTIMPL);
        CHECK(g_pCoGetApartmentID(-1, (DWORD *)(void *)(raw + 1)) == CO_E_NOTINITIALIZED);
        DWORD cur = 0;
        memcpy(&cur, raw + 1, sizeof(cur));
        CHECK(cur == sentinel && raw[0] == 0xA5 && raw[5] == 0xA5);

        /* Explicit STA on main thread. */
        CHECK(g_pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);
        CHECK(g_pInternalIsApartmentInitialized() == TRUE);
        CHECK(g_pCoGetApartmentID(-1, (DWORD *)(void *)(raw + 1)) == S_OK);
        DWORD sta1 = 0;
        memcpy(&sta1, raw + 1, sizeof(sta1));
        CHECK(sta1 != 0 && raw[0] == 0xA5 && raw[5] == 0xA5);

        DWORD sta1_again = 0;
        CHECK(g_pCoGetApartmentID(-1, &sta1_again) == S_OK);
        CHECK(sta1_again == sta1);

        /* Worker thread sees FALSE while only main thread is STA, then gets distinct STA ID. */
        AptThreadCtx wsta;
        memset(&wsta, 0, sizeof(wsta));
        wsta.coinit_flags = COINIT_APARTMENTTHREADED;
        HANDLE th1 = CreateThread(NULL, 0, apt_worker_thread, &wsta, 0, NULL);
        CHECK(th1 != NULL);
        CHECK(WaitForSingleObject(th1, 5000) == WAIT_OBJECT_0);
        CloseHandle(th1);
        CHECK(wsta.init_before == FALSE);
        CHECK(wsta.hr_before == CO_E_NOTINITIALIZED && wsta.id_before == 0x11223344u);
        CHECK(wsta.init_after == TRUE && wsta.hr_after == S_OK);
        CHECK(wsta.id_after != 0 && wsta.id_after != sta1);
        CHECK(wsta.init_post_uninit == FALSE);

        /* Uninit and reinit main STA yields a fresh distinct apartment ID. */
        g_pCoUninitialize();
        CHECK(g_pInternalIsApartmentInitialized() == FALSE);
        CHECK(g_pCoGetApartmentID(-1, &sta1_again) == CO_E_NOTINITIALIZED);
        CHECK(sta1_again == sta1);

        CHECK(g_pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);
        DWORD sta1_reinit = 0;
        CHECK(g_pCoGetApartmentID(-1, &sta1_reinit) == S_OK);
        CHECK(sta1_reinit != 0 && sta1_reinit != sta1);
        g_pCoUninitialize();
        CHECK(g_pInternalIsApartmentInitialized() == FALSE);

        /* Implicit + explicit MTA via CoIncrementMTAUsage shares one apartment ID across threads. */
        void *cookie = NULL;
        CHECK(pCoIncrementMTAUsage(&cookie) == S_OK && cookie != NULL);
        CHECK(g_pInternalIsApartmentInitialized() == TRUE);
        DWORD mta_id = 0;
        CHECK(g_pCoGetApartmentID(-1, &mta_id) == S_OK && mta_id != 0);

        AptThreadCtx wmta;
        memset(&wmta, 0, sizeof(wmta));
        wmta.coinit_flags = COINIT_MULTITHREADED;
        HANDLE th2 = CreateThread(NULL, 0, apt_worker_thread, &wmta, 0, NULL);
        CHECK(th2 != NULL);
        CHECK(WaitForSingleObject(th2, 5000) == WAIT_OBJECT_0);
        CloseHandle(th2);
        CHECK(wmta.init_before == TRUE && wmta.hr_before == S_OK && wmta.id_before == mta_id);
        CHECK(wmta.init_after == TRUE && wmta.hr_after == S_OK && wmta.id_after == mta_id);
        CHECK(wmta.init_post_uninit == TRUE);

        CHECK(pCoDecrementMTAUsage(cookie) == S_OK);
        CHECK(g_pInternalIsApartmentInitialized() == FALSE);
        DWORD after_mta = 0x55667788u;
        CHECK(g_pCoGetApartmentID(-1, &after_mta) == CO_E_NOTINITIALIZED);
        CHECK(after_mta == 0x55667788u);
    }

    /* 3. FreePropVariantArrayWorker: external COM Release vs internal CoTaskMemFree mode. */
    {
        CHECK(pFreePropVariantArrayWorker(0, NULL, FALSE) == S_OK);
        CHECK(pFreePropVariantArrayWorker(0, NULL, TRUE) == S_OK);
        CHECK(pFreePropVariantArrayWorker(1, NULL, FALSE) == E_INVALIDARG);
        CHECK(pFreePropVariantArrayWorker(1, NULL, TRUE) == E_INVALIDARG);
        CHECK(pFreePropVariantArrayWorker(1, (PROPVARIANT *)(uintptr_t)0x1000u, FALSE) == E_INVALIDARG);

        MockUnk u1 = { g_mock_unk_vtbl, 1, 0 };
        MockUnk u2 = { g_mock_unk_vtbl, 1, 0 };

        PROPVARIANT ext[4];
        memset(ext, 0, sizeof(ext));
        ext[0].vt = VT_STREAM;
        ext[0].pStream = (IStream *)(void *)&u1;

        ext[1].vt = 0x004A; /* Invalid VARTYPE -> STG_E_INVALIDPARAMETER */

        VERSIONEDSTREAM *vs = (VERSIONEDSTREAM *)pCoTaskMemAlloc(sizeof(VERSIONEDSTREAM));
        CHECK(vs != NULL);
        memset(vs, 0, sizeof(*vs));
        vs->pStream = (IStream *)(void *)&u2;
        ext[2].vt = VT_VERSIONED_STREAM;
        ext[2].pVersionedStream = vs;

        char *str = (char *)pCoTaskMemAlloc(12);
        CHECK(str != NULL);
        memcpy(str, "hello", 6);
        ext[3].vt = VT_LPSTR;
        ext[3].pszVal = str;

        CHECK(pFreePropVariantArrayWorker(4, ext, FALSE) == STG_E_INVALIDPARAMETER);
        CHECK(u1.releases == 1 && u1.refs == 0);
        CHECK(u2.releases == 1 && u2.refs == 0);
        for (int i = 0; i < 4; ++i) {
            CHECK(ext[i].vt == VT_EMPTY);
        }

        /* Internal mode (fInternal = TRUE) on unaligned array with CoTaskMemAlloc strings. */
        BYTE raw[sizeof(PROPVARIANT) * 5 + 2];
        memset(raw, 0x5A, sizeof(raw));
        BYTE *arr = raw + 1;
        memset(arr, 0, sizeof(PROPVARIANT) * 5);

        const VARTYPE vts[4] = { VT_STREAM, VT_STORAGE, VT_STREAMED_OBJECT, VT_STORED_OBJECT };
        for (int i = 0; i < 4; ++i) {
            void *name = pCoTaskMemAlloc(16);
            CHECK(name != NULL);
            memset(name, 0x41, 16);
            PROPVARIANT pv;
            memset(&pv, 0, sizeof(pv));
            pv.vt = vts[i];
            pv.pStream = (IStream *)name;
            memcpy(arr + (size_t)i * sizeof(PROPVARIANT), &pv, sizeof(pv));
        }
        VERSIONEDSTREAM *vs_int = (VERSIONEDSTREAM *)pCoTaskMemAlloc(sizeof(VERSIONEDSTREAM));
        void *vs_name = pCoTaskMemAlloc(16);
        CHECK(vs_int != NULL && vs_name != NULL);
        memset(vs_int, 0, sizeof(*vs_int));
        vs_int->pStream = (IStream *)vs_name;
        PROPVARIANT pv4;
        memset(&pv4, 0, sizeof(pv4));
        pv4.vt = VT_VERSIONED_STREAM;
        pv4.pVersionedStream = vs_int;
        memcpy(arr + 4 * sizeof(PROPVARIANT), &pv4, sizeof(pv4));

        CHECK(pFreePropVariantArrayWorker(5, (PROPVARIANT *)(void *)arr, TRUE) == S_OK);
        CHECK(raw[0] == 0x5A && raw[sizeof(raw) - 1] == 0x5A);
        for (size_t i = 0; i < sizeof(PROPVARIANT) * 5; ++i) {
            CHECK(arr[i] == 0);
        }
    }

    /* 4. InternalCCFreeUnused: uninitialized and STA-initialized sweep preserving LastError. */
    {
        const DWORD sentinel = 0x24681357u;
        SetLastError(sentinel);
        CHECK(pInternalCCFreeUnused(0) == S_OK);
        CHECK(GetLastError() == sentinel);

        CHECK(g_pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);
        SetLastError(sentinel);
        CHECK(pInternalCCFreeUnused(0) == S_OK);
        CHECK(pInternalCCFreeUnused(INFINITE) == S_OK);
        CHECK(GetLastError() == sentinel);
        g_pCoUninitialize();
    }

    /* 5. GetFuncDescs & ReleaseFuncDescs: guest ITypeInfo inheritance chain and ref balance. */
    {
        CHECK(pGetFuncDescs(NULL, NULL) == E_INVALIDARG);
        CHECK(pReleaseFuncDescs(0, NULL) == S_OK);
        CHECK(pReleaseFuncDescs(4, NULL) == S_OK);

        MockTypeInfo root;
        MockTypeInfo base;
        MockTypeInfo deriv;
        memset(&root, 0, sizeof(root));
        memset(&base, 0, sizeof(base));
        memset(&deriv, 0, sizeof(deriv));

        root.vtbl = g_ti_vtbl;
        root.refs = 1;
        root.attr.guid = G_IID_IUNKNOWN;

        base.vtbl = g_ti_vtbl;
        base.refs = 1;
        base.base = &root;
        base.attr.guid = G_IID_BASE;
        base.attr.cFuncs = 1;
        base.attr.cbSizeVft = 32;
        base.attr.cImplTypes = 1;
        base.fd.oVft = 24; /* slot 3 */

        deriv.vtbl = g_ti_vtbl;
        deriv.refs = 1;
        deriv.base = &base;
        deriv.attr.guid = G_IID_DERIV;
        deriv.attr.cFuncs = 1;
        deriv.attr.cbSizeVft = 40;
        deriv.attr.cImplTypes = 1;
        deriv.fd.oVft = 32; /* slot 4 */

        TestMethodInfo methods[5];
        memset(methods, 0, sizeof(methods));

        CHECK(pGetFuncDescs(&deriv, methods) == S_OK);
        CHECK(methods[0].pFuncDesc == NULL && methods[1].pFuncDesc == NULL && methods[2].pFuncDesc == NULL);
        CHECK(methods[3].pFuncDesc == &base.fd && methods[3].pTypeInfo == &base);
        CHECK(methods[4].pFuncDesc == &deriv.fd && methods[4].pTypeInfo == &deriv);
        CHECK(root.attr_outstanding == 0 && base.attr_outstanding == 0 && deriv.attr_outstanding == 0);
        CHECK(root.refs == 1 && base.refs == 2 && deriv.refs == 2);
        CHECK(base.fd_outstanding == 1 && deriv.fd_outstanding == 1);

        CHECK(pReleaseFuncDescs(5, methods) == S_OK);
        for (int i = 0; i < 5; ++i) {
            CHECK(methods[i].pFuncDesc == NULL && methods[i].pTypeInfo == NULL);
        }
        CHECK(base.fd_outstanding == 0 && deriv.fd_outstanding == 0);
        CHECK(root.refs == 1 && base.refs == 1 && deriv.refs == 1);
    }

    /* 6. NdrpFindInterface: binary search (>= 8 elements), linear fallback, custom PIIDLookup. */
    {
        GUID bs_iids[12];
        TestProxyHdr bs_hdrs[12];
        const void *bs_ptrs[12];
        for (int i = 0; i < 12; ++i) {
            BYTE bytes[16];
            memset(bytes, 0, sizeof(bytes));
            bytes[0] = (BYTE)(i * 10 + 1);
            bytes[15] = 0x46;
            memcpy(&bs_iids[i], bytes, 16);
            bs_hdrs[i].pStublessProxyInfo = NULL;
            bs_hdrs[i].piid = &bs_iids[i];
            bs_ptrs[i] = &bs_hdrs[i];
        }

        TestProxyFileInfo pfi_bs;
        memset(&pfi_bs, 0, sizeof(pfi_bs));
        pfi_bs.pProxyVtblList = bs_ptrs;
        pfi_bs.pIIDLookupRtn = (void *)(uintptr_t)(~(uintptr_t)0);
        pfi_bs.TableSize = 12;
        pfi_bs.TableVersion = 1;

        TestProxyHdr lin_proxy = { NULL, &G_IID_LINEAR };
        TestStubHdr lin_stub = { &G_IID_LINEAR };
        const void *lin_proxy_list[2] = { &lin_proxy, NULL };
        const void *lin_stub_list[1] = { &lin_stub };

        TestProxyFileInfo pfi_lin;
        memset(&pfi_lin, 0, sizeof(pfi_lin));
        pfi_lin.pProxyVtblList = lin_proxy_list;
        pfi_lin.pStubVtblList = lin_stub_list;
        pfi_lin.pIIDLookupRtn = NULL;
        pfi_lin.TableSize = 1;
        pfi_lin.TableVersion = 0;

        TestProxyFileInfo pfi_custom;
        memset(&pfi_custom, 0, sizeof(pfi_custom));
        pfi_custom.pIIDLookupRtn = (void *)guest_iid_lookup;
        pfi_custom.TableVersion = 1;

        const void *list[4] = { &pfi_bs, &pfi_lin, &pfi_custom, NULL };

        /* Binary search hits at low, mid, and high boundaries with unaligned outputs. */
        const int targets[3] = { 0, 5, 11 };
        for (int t = 0; t < 3; ++t) {
            BYTE raw_pfi[10];
            BYTE raw_idx[6];
            memset(raw_pfi, 0xCC, sizeof(raw_pfi));
            memset(raw_idx, 0xDD, sizeof(raw_idx));
            CHECK(pNdrpFindInterface(
                      list,
                      &bs_iids[targets[t]],
                      (const void **)(void *)(raw_pfi + 1),
                      (LONG *)(void *)(raw_idx + 1)) == TRUE);
            const void *got_pfi = NULL;
            LONG got_idx = -1;
            memcpy(&got_pfi, raw_pfi + 1, sizeof(got_pfi));
            memcpy(&got_idx, raw_idx + 1, sizeof(got_idx));
            CHECK(got_pfi == &pfi_bs && got_idx == targets[t]);
            CHECK(raw_pfi[0] == 0xCC && raw_pfi[9] == 0xCC);
            CHECK(raw_idx[0] == 0xDD && raw_idx[5] == 0xDD);
        }

        /* Linear fallback hit + NULL optional out-pointers. */
        const void *got_pfi = NULL;
        LONG got_idx = -1;
        CHECK(pNdrpFindInterface(list, &G_IID_LINEAR, &got_pfi, &got_idx) == TRUE);
        CHECK(got_pfi == &pfi_lin && got_idx == 0);
        CHECK(pNdrpFindInterface(list, &G_IID_LINEAR, NULL, NULL) == TRUE);

        /* Custom guest PIIDLookup callback hit. */
        got_pfi = NULL;
        got_idx = -1;
        CHECK(pNdrpFindInterface(list, &G_IID_CUSTOM, &got_pfi, &got_idx) == TRUE);
        CHECK(got_pfi == &pfi_custom && got_idx == 9);

        /* Miss and NULL inputs. */
        CHECK(pNdrpFindInterface(list, &G_IID_MISSING, &got_pfi, &got_idx) == FALSE);
        CHECK(pNdrpFindInterface(NULL, &G_IID_MISSING, NULL, NULL) == FALSE);
        CHECK(pNdrpFindInterface(list, NULL, NULL, NULL) == FALSE);
    }

    puts("PASS zero_combase_retail");
    return 0;
}
