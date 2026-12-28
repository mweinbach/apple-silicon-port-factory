// Dynamic Win64 guest test for verified guest-local combase.dll exports:
//   InternalRegisterWindowPropInterface   (Win10 10.0.10240 #415, RVA 0xccbb0)
//   InternalGetWindowPropInterface        (Win10 10.0.10240 #402, RVA 0xcd0c0)
//   InternalCCGetClassInformationForDde   (Win11 10.0.26100 #469, RVA 0x1cbac0)
//   InternalCCGetClassInformationFromKey  (Win11 10.0.26100 #470, RVA 0x1cbae0)
//   InternalCCSetDdeServerWindow          (Win11 10.0.26100 #471, RVA 0x1cbb00)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define G_GUARD_STRIDE          0x4000u
#define G_WIP_COOKIE_BASE       0x1388ULL
#define G_CLSCTX_INPROC_SERVER  1u
#define G_CLSCTX_LOCAL_SERVER   4u
#define G_CLSCTX_REMOTE_SERVER  16u
#define G_REGCLS_SINGLEUSE      0u
#define G_REGCLS_MULTIPLEUSE    1u
#define G_MSHCTX_INPROC         3u
#define G_MSHLFLAGS_NORMAL      0u
#define G_COINIT_STA            0x2u
#define G_APTTYPE_CURRENT       (-1)
#define G_WM_USER               0x0400u

#define G_S_OK                  ((HRESULT)0x00000000L)
#define G_E_INVALIDARG          ((HRESULT)0x80070057L)
#define G_E_ACCESSDENIED        ((HRESULT)0x80070005L)
#define G_E_POINTER             ((HRESULT)0x80004003L)
#define G_E_NOINTERFACE         ((HRESULT)0x80004002L)

typedef struct G_STDOBJREF {
    DWORD flags;
    DWORD cPublicRefs;
    uint64_t oxid;
    uint64_t oid;
    GUID ipid;
} G_STDOBJREF;

typedef struct G_DUALSTRINGARRAY {
    uint16_t wNumEntries;
    uint16_t wSecurityOffset;
    uint16_t aStringArray[1];
} G_DUALSTRINGARRAY;

typedef struct G_OXID_INFO {
    DWORD dwTid;
    DWORD dwPid;
    DWORD dwAuthnHint;
    uint16_t wMajorVersion;
    uint16_t wMinorVersion;
    GUID ipidRemUnknown;
    DWORD dwFlags;
    DWORD dwReservedPad;
    G_DUALSTRINGARRAY *psa;
    GUID guidProcessIdentifier;
} G_OXID_INFO;

typedef struct G_DDECLASSINFO {
    DWORD dwContextMask;
    BOOL fClaimFactory;
    DWORD dwContext;
    DWORD dwFlags;
    DWORD dwThreadId;
    DWORD dwRegistrationKey;
    void *punk;
} G_DDECLASSINFO;

_Static_assert(sizeof(GUID) == 16, "Win64 GUID size");
_Static_assert(sizeof(G_STDOBJREF) == 0x28, "Win64 tagSTDOBJREF size");
_Static_assert(offsetof(G_STDOBJREF, ipid) == 0x18, "tagSTDOBJREF.ipid offset");
_Static_assert(sizeof(G_OXID_INFO) == 0x40, "Win10 tagOXID_INFO size");
_Static_assert(offsetof(G_OXID_INFO, psa) == 0x28, "tagOXID_INFO.psa offset");
_Static_assert(offsetof(G_OXID_INFO, guidProcessIdentifier) == 0x30, "tagOXID_INFO.guidProcessIdentifier offset");
_Static_assert(sizeof(G_DDECLASSINFO) == 0x20, "Win64 _tagDdeClassInfo size");
_Static_assert(offsetof(G_DDECLASSINFO, dwRegistrationKey) == 0x14, "_tagDdeClassInfo.dwRegistrationKey offset");
_Static_assert(offsetof(G_DDECLASSINFO, punk) == 0x18, "_tagDdeClassInfo.punk offset");

typedef HRESULT (WINAPI *fn_InternalRegisterWindowPropInterface)(
    HWND, const void *, const void *, BOOL, uint64_t *);
typedef HRESULT (WINAPI *fn_InternalGetWindowPropInterface)(
    HWND, uint64_t, BOOL, void *, void *);
typedef BOOL (WINAPI *fn_InternalCCGetClassInformationForDde)(const GUID *, void *);
typedef BOOL (WINAPI *fn_InternalCCGetClassInformationFromKey)(void *);
typedef BOOL (WINAPI *fn_InternalCCSetDdeServerWindow)(DWORD, HWND);

typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void (WINAPI *fn_CoUninitialize)(void);
typedef HRESULT (WINAPI *fn_CoGetApartmentID)(int32_t, DWORD *);
typedef HRESULT (WINAPI *fn_CoGetProcessIdentifier)(GUID *);
typedef HRESULT (WINAPI *fn_CoRegisterClassObject)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_CoRevokeClassObject)(DWORD);
typedef HRESULT (WINAPI *fn_CoSuspendClassObjects)(void);
typedef HRESULT (WINAPI *fn_CoResumeClassObjects)(void);
typedef HRESULT (WINAPI *fn_CoMarshalInterface)(void *, const GUID *, void *, DWORD, void *, DWORD);
typedef HRESULT (WINAPI *fn_CoUnmarshalInterface)(void *, const GUID *, void **);
typedef HRESULT (WINAPI *fn_CreateStreamOnHGlobal)(HGLOBAL, BOOL, void **);
typedef void (WINAPI *fn_CoTaskMemFree)(void *);

typedef ATOM (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef HWND (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *fn_DestroyWindow)(HWND);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

typedef HRESULT (WINAPI *fn_IStream_Read)(void *, void *, ULONG, ULONG *);
typedef HRESULT (WINAPI *fn_IStream_Write)(void *, const void *, ULONG, ULONG *);
typedef HRESULT (WINAPI *fn_IStream_Seek)(void *, int64_t, DWORD, uint64_t *);
typedef ULONG (WINAPI *fn_IUnknown_Release)(void *);

static const GUID G_IID_IUNKNOWN = {
    0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_IID_ICLASSFACTORY = {
    0x00000001, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const GUID G_CLSID_MULTI = {
    0x11001100, 0x2200, 0x4000, { 0x80, 0x00, 0x00, 0x11, 0x22, 0x33, 0x44, 0x01 }
};
static const GUID G_CLSID_SINGLE = {
    0x11001100, 0x2200, 0x4000, { 0x80, 0x00, 0x00, 0x11, 0x22, 0x33, 0x44, 0x02 }
};
static const GUID G_IPID_REM_UNK = {
    0xaabbccdd, 0x1122, 0x3344, { 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc }
};

/* --- Guest COM IClassFactory implementation --- */
typedef struct GuestFactory GuestFactory;
typedef struct GuestFactoryVtbl {
    HRESULT (WINAPI *QueryInterface)(GuestFactory *, const GUID *, void **);
    ULONG (WINAPI *AddRef)(GuestFactory *);
    ULONG (WINAPI *Release)(GuestFactory *);
    HRESULT (WINAPI *CreateInstance)(GuestFactory *, void *, const GUID *, void **);
    HRESULT (WINAPI *LockServer)(GuestFactory *, BOOL);
} GuestFactoryVtbl;

struct GuestFactory {
    const GuestFactoryVtbl *lpVtbl;
    LONG refs;
    LONG qi_hits;
};

static HRESULT WINAPI gf_qi(GuestFactory *self, const GUID *riid, void **ppv) {
    if (!ppv) return G_E_POINTER;
    *ppv = NULL;
    if (!riid) return G_E_POINTER;
    InterlockedIncrement(&self->qi_hits);
    if (memcmp(riid, &G_IID_IUNKNOWN, sizeof(GUID)) == 0 ||
        memcmp(riid, &G_IID_ICLASSFACTORY, sizeof(GUID)) == 0) {
        InterlockedIncrement(&self->refs);
        *ppv = self;
        return G_S_OK;
    }
    return G_E_NOINTERFACE;
}

static ULONG WINAPI gf_addref(GuestFactory *self) {
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG WINAPI gf_release(GuestFactory *self) {
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT WINAPI gf_create_instance(
    GuestFactory *self, void *outer, const GUID *riid, void **ppv) {
    (void)self;
    (void)outer;
    (void)riid;
    if (ppv) *ppv = NULL;
    return G_E_NOINTERFACE;
}

static HRESULT WINAPI gf_lock_server(GuestFactory *self, BOOL lock) {
    (void)self;
    (void)lock;
    return G_S_OK;
}

static const GuestFactoryVtbl g_factory_vtbl = {
    gf_qi, gf_addref, gf_release, gf_create_instance, gf_lock_server
};

static fn_DefWindowProcW g_pDefWindowProcW = NULL;
static volatile LONG g_wm_user_count = 0;
static volatile HWND g_wm_user_last_hwnd = NULL;

static LRESULT CALLBACK dde_test_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == G_WM_USER) {
        g_wm_user_last_hwnd = hwnd;
        InterlockedIncrement(&g_wm_user_count);
        return 1;
    }
    return g_pDefWindowProcW ? g_pDefWindowProcW(hwnd, msg, wp, lp) : 0;
}

static ULONG call_release(void *obj) {
    void **vtbl = *(void ***)obj;
    fn_IUnknown_Release rel = (fn_IUnknown_Release)vtbl[2];
    return rel(obj);
}

static HRESULT call_stream_read(void *stm, void *buf, ULONG cb, ULONG *read_cb) {
    void **vtbl = *(void ***)stm;
    fn_IStream_Read fn = (fn_IStream_Read)vtbl[3];
    return fn(stm, buf, cb, read_cb);
}

static HRESULT call_stream_write(void *stm, const void *buf, ULONG cb, ULONG *written) {
    void **vtbl = *(void ***)stm;
    fn_IStream_Write fn = (fn_IStream_Write)vtbl[4];
    return fn(stm, buf, cb, written);
}

static HRESULT call_stream_seek0(void *stm) {
    void **vtbl = *(void ***)stm;
    fn_IStream_Seek fn = (fn_IStream_Seek)vtbl[5];
    return fn(stm, 0, 0, NULL);
}

typedef struct CrossAptArgs {
    fn_CoInitializeEx pCoInitializeEx;
    fn_CoUninitialize pCoUninitialize;
    fn_InternalCCGetClassInformationForDde pForDde;
    fn_InternalCCGetClassInformationFromKey pFromKey;
    DWORD key;
    BOOL res_clsid;
    BOOL res_key;
    void *punk_clsid;
    void *punk_key;
} CrossAptArgs;

static DWORD WINAPI cross_apt_thread(LPVOID param) {
    CrossAptArgs *a = (CrossAptArgs *)param;
    if (a->pCoInitializeEx(NULL, G_COINIT_STA) != G_S_OK) return 1;
    G_DDECLASSINFO info;
    memset(&info, 0, sizeof(info));
    info.dwContextMask = G_CLSCTX_INPROC_SERVER | G_CLSCTX_LOCAL_SERVER;
    info.fClaimFactory = 0;
    info.dwRegistrationKey = a->key;
    info.punk = (void *)(uintptr_t)0x1234;
    a->res_clsid = a->pForDde(&G_CLSID_MULTI, &info);
    a->punk_clsid = info.punk;
    info.punk = (void *)(uintptr_t)0x1234;
    info.dwRegistrationKey = a->key;
    a->res_key = a->pFromKey(&info);
    a->punk_key = info.punk;
    a->pCoUninitialize();
    return 0;
}

static int test_window_prop_interface(
    HMODULE combase, HMODULE ole32, HMODULE user32, BYTE *boundary) {
    GET(combase, fn_InternalRegisterWindowPropInterface, InternalRegisterWindowPropInterface);
    GET(combase, fn_InternalGetWindowPropInterface, InternalGetWindowPropInterface);
    GET(combase, fn_CoMarshalInterface, CoMarshalInterface);
    GET(combase, fn_CoUnmarshalInterface, CoUnmarshalInterface);
    GET(combase, fn_CoGetProcessIdentifier, CoGetProcessIdentifier);
    GET(ole32, fn_CreateStreamOnHGlobal, CreateStreamOnHGlobal);
    GET(ole32, fn_CoTaskMemFree, CoTaskMemFree);
    GET(user32, fn_CreateWindowExW, CreateWindowExW);
    GET(user32, fn_DestroyWindow, DestroyWindow);

    HWND hwnd1 = pCreateWindowExW(
        0, L"ComWin110TestClass", L"Wip1", 0, 0, 0, 32, 32, NULL, NULL, NULL, NULL);
    HWND hwnd2 = pCreateWindowExW(
        0, L"ComWin110TestClass", L"Wip2", 0, 0, 0, 32, 32, NULL, NULL, NULL, NULL);
    CHECK(hwnd1 != NULL && hwnd2 != NULL && hwnd1 != hwnd2);

    /* Marshal a real guest COM object to extract a genuine standard STDOBJREF. */
    GuestFactory target = { &g_factory_vtbl, 1, 0 };
    void *stm = NULL;
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &stm) == G_S_OK && stm != NULL);
    CHECK(pCoMarshalInterface(
        stm, &G_IID_IUNKNOWN, &target, G_MSHCTX_INPROC, NULL, G_MSHLFLAGS_NORMAL) == G_S_OK);
    CHECK(call_stream_seek0(stm) == G_S_OK);
    BYTE objref[68];
    ULONG read_cb = 0;
    CHECK(call_stream_read(stm, objref, sizeof(objref), &read_cb) == G_S_OK && read_cb == 68u);
    call_release(stm);

    G_STDOBJREF std_in;
    memcpy(&std_in, objref + 24, sizeof(std_in));

    GUID proc_id;
    memset(&proc_id, 0, sizeof(proc_id));
    CHECK(pCoGetProcessIdentifier(&proc_id) == G_S_OK);

    uint16_t psa_storage[10];
    psa_storage[0] = 6u; /* wNumEntries */
    psa_storage[1] = 4u; /* wSecurityOffset */
    psa_storage[2] = 0x0010u;
    psa_storage[3] = (uint16_t)'n';
    psa_storage[4] = (uint16_t)'c';
    psa_storage[5] = 0u;
    psa_storage[6] = 0x000au;
    psa_storage[7] = 0u;

    G_OXID_INFO oxid_in;
    memset(&oxid_in, 0, sizeof(oxid_in));
    oxid_in.dwTid = GetCurrentThreadId();
    oxid_in.dwPid = GetCurrentProcessId();
    oxid_in.dwAuthnHint = 2u;
    oxid_in.wMajorVersion = 5u;
    oxid_in.wMinorVersion = 7u;
    oxid_in.ipidRemUnknown = G_IPID_REM_UNK;
    oxid_in.dwFlags = 0x01000000u;
    oxid_in.psa = (G_DUALSTRINGARRAY *)(void *)psa_storage;
    oxid_in.guidProcessIdentifier = proc_id;

    /* 1. Positive unaligned register + deep-copy + unaligned peek + CoUnmarshalInterface. */
    BYTE std_raw[sizeof(G_STDOBJREF) + 2];
    BYTE oxid_raw[sizeof(G_OXID_INFO) + 2];
    BYTE cookie_raw[sizeof(uint64_t) + 2];
    memset(std_raw, 0xAA, sizeof(std_raw));
    memset(oxid_raw, 0xBB, sizeof(oxid_raw));
    memset(cookie_raw, 0xCC, sizeof(cookie_raw));
    memcpy(std_raw + 1, &std_in, sizeof(std_in));
    memcpy(oxid_raw + 1, &oxid_in, sizeof(oxid_in));

    CHECK(pInternalRegisterWindowPropInterface(
        hwnd1, std_raw + 1, oxid_raw + 1, TRUE, (uint64_t *)(void *)(cookie_raw + 1)) == G_S_OK);
    CHECK(cookie_raw[0] == 0xCC && cookie_raw[sizeof(cookie_raw) - 1] == 0xCC);
    uint64_t cookie1 = 0;
    memcpy(&cookie1, cookie_raw + 1, sizeof(cookie1));
    CHECK(cookie1 >= G_WIP_COOKIE_BASE);

    /* Mutate caller's psa buffer to verify independent server-side copy. */
    psa_storage[2] = 0xDEADu;

    /* Multiple cookies on the same live HWND (drag-drop + clipboard). */
    psa_storage[2] = 0x0010u;
    uint64_t cookie_second = 0;
    CHECK(pInternalRegisterWindowPropInterface(
        hwnd1, &std_in, &oxid_in, FALSE, &cookie_second) == G_S_OK);
    CHECK(cookie_second >= G_WIP_COOKIE_BASE && cookie_second != cookie1);

    /* Wrong live HWND must fail with E_ACCESSDENIED. */
    G_STDOBJREF out_std;
    G_OXID_INFO out_oxid;
    memset(&out_std, 0, sizeof(out_std));
    memset(&out_oxid, 0, sizeof(out_oxid));
    CHECK(pInternalGetWindowPropInterface(
        hwnd2, cookie1, FALSE, &out_std, &out_oxid) == G_E_ACCESSDENIED);

    /* Peek (fRevoke=FALSE) into unaligned output buffers. */
    BYTE out_std_raw[sizeof(G_STDOBJREF) + 2];
    BYTE out_oxid_raw[sizeof(G_OXID_INFO) + 2];
    memset(out_std_raw, 0xDD, sizeof(out_std_raw));
    memset(out_oxid_raw, 0xEE, sizeof(out_oxid_raw));
    CHECK(pInternalGetWindowPropInterface(
        hwnd1, cookie1, FALSE, out_std_raw + 1, out_oxid_raw + 1) == G_S_OK);
    CHECK(out_std_raw[0] == 0xDD && out_std_raw[sizeof(out_std_raw) - 1] == 0xDD);
    CHECK(out_oxid_raw[0] == 0xEE && out_oxid_raw[sizeof(out_oxid_raw) - 1] == 0xEE);

    memcpy(&out_std, out_std_raw + 1, sizeof(out_std));
    memcpy(&out_oxid, out_oxid_raw + 1, sizeof(out_oxid));
    CHECK(memcmp(&out_std, &std_in, sizeof(std_in)) == 0);
    CHECK(out_oxid.dwTid == oxid_in.dwTid && out_oxid.dwPid == oxid_in.dwPid);
    CHECK(out_oxid.dwAuthnHint == 2u && out_oxid.wMajorVersion == 5u && out_oxid.wMinorVersion == 7u);
    CHECK(memcmp(&out_oxid.ipidRemUnknown, &G_IPID_REM_UNK, sizeof(GUID)) == 0);
    CHECK(memcmp(&out_oxid.guidProcessIdentifier, &proc_id, sizeof(GUID)) == 0);
    CHECK(out_oxid.psa != NULL);
    CHECK(out_oxid.psa->wNumEntries == 6u && out_oxid.psa->wSecurityOffset == 4u);
    CHECK(out_oxid.psa->aStringArray[0] == 0x0010u && out_oxid.psa->aStringArray[1] == (uint16_t)'n');
    pCoTaskMemFree(out_oxid.psa);

    /* Reconstruct OBJREF stream from retrieved STDOBJREF and unmarshal back to live COM object. */
    BYTE rebuilt[68];
    memcpy(rebuilt, objref, 24);
    memcpy(rebuilt + 24, &out_std, sizeof(out_std));
    memset(rebuilt + 64, 0, 4);
    void *ustm = NULL;
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &ustm) == G_S_OK && ustm != NULL);
    ULONG written = 0;
    CHECK(call_stream_write(ustm, rebuilt, sizeof(rebuilt), &written) == G_S_OK && written == 68u);
    CHECK(call_stream_seek0(ustm) == G_S_OK);
    void *recovered = NULL;
    CHECK(pCoUnmarshalInterface(ustm, &G_IID_IUNKNOWN, &recovered) == G_S_OK);
    CHECK(recovered == (void *)&target);
    call_release(recovered);
    call_release(ustm);

    /* Revoke (fRevoke=TRUE) succeeds once, then second lookup fails E_INVALIDARG. */
    CHECK(pInternalGetWindowPropInterface(hwnd1, cookie1, TRUE, &out_std, &out_oxid) == G_S_OK);
    CHECK(out_oxid.psa != NULL);
    pCoTaskMemFree(out_oxid.psa);
    CHECK(pInternalGetWindowPropInterface(hwnd1, cookie1, FALSE, &out_std, &out_oxid) == G_E_INVALIDARG);

    /* Second cookie on hwnd1 is still active until revoked. */
    CHECK(pInternalGetWindowPropInterface(hwnd1, cookie_second, TRUE, &out_std, &out_oxid) == G_S_OK);
    CHECK(out_oxid.psa != NULL);
    pCoTaskMemFree(out_oxid.psa);

    /* 2. Live HWND lifetime: DestroyWindow invalidates active cookie & blocks new registration. */
    uint64_t cookie_dead = 0;
    CHECK(pInternalRegisterWindowPropInterface(hwnd2, &std_in, &oxid_in, FALSE, &cookie_dead) == G_S_OK);
    CHECK(pDestroyWindow(hwnd2) == TRUE);
    CHECK(pInternalGetWindowPropInterface(hwnd2, cookie_dead, FALSE, &out_std, &out_oxid) == G_E_INVALIDARG);
    CHECK(pInternalRegisterWindowPropInterface(hwnd2, &std_in, &oxid_in, FALSE, &cookie_dead) == G_E_INVALIDARG);

    /* 3. Error paths (NULLs, invalid DUALSTRINGARRAY, bogus cookies). */
    uint64_t bad_cookie = 999ULL;
    CHECK(pInternalRegisterWindowPropInterface(NULL, &std_in, &oxid_in, TRUE, &bad_cookie) == G_E_INVALIDARG);
    CHECK(bad_cookie == 0ULL);
    CHECK(pInternalRegisterWindowPropInterface(hwnd1, NULL, &oxid_in, TRUE, &bad_cookie) == G_E_INVALIDARG);
    CHECK(pInternalRegisterWindowPropInterface(hwnd1, &std_in, NULL, TRUE, &bad_cookie) == G_E_INVALIDARG);
    CHECK(pInternalRegisterWindowPropInterface(hwnd1, &std_in, &oxid_in, TRUE, NULL) == G_E_INVALIDARG);

    G_OXID_INFO bad_oxid = oxid_in;
    bad_oxid.psa = NULL;
    CHECK(pInternalRegisterWindowPropInterface(hwnd1, &std_in, &bad_oxid, TRUE, &bad_cookie) == G_E_INVALIDARG);

    uint16_t bad_psa[4] = { 2u, 5u, 0u, 0u }; /* wSecurityOffset > wNumEntries */
    bad_oxid.psa = (G_DUALSTRINGARRAY *)(void *)bad_psa;
    CHECK(pInternalRegisterWindowPropInterface(hwnd1, &std_in, &bad_oxid, TRUE, &bad_cookie) == G_E_INVALIDARG);

    CHECK(pInternalGetWindowPropInterface(hwnd1, 0ULL, FALSE, &out_std, &out_oxid) == G_E_INVALIDARG);
    CHECK(pInternalGetWindowPropInterface(hwnd1, G_WIP_COOKIE_BASE - 1ULL, FALSE, &out_std, &out_oxid) == G_E_INVALIDARG);
    CHECK(pInternalGetWindowPropInterface(hwnd1, G_WIP_COOKIE_BASE, FALSE, NULL, &out_oxid) == G_E_INVALIDARG);
    CHECK(pInternalGetWindowPropInterface(hwnd1, G_WIP_COOKIE_BASE, FALSE, &out_std, NULL) == G_E_INVALIDARG);

    /* 4. Guard-page checks (0x4000 stride). */
    CHECK(pInternalRegisterWindowPropInterface(
        hwnd1, boundary - 8, &oxid_in, TRUE, &bad_cookie) == G_E_INVALIDARG);
    CHECK(pInternalRegisterWindowPropInterface(
        hwnd1, &std_in, boundary - 16, TRUE, &bad_cookie) == G_E_INVALIDARG);
    CHECK(pInternalRegisterWindowPropInterface(
        hwnd1, &std_in, &oxid_in, TRUE, (uint64_t *)(void *)(boundary - 4)) == G_E_INVALIDARG);

    /* psa header straddling guard boundary. */
    bad_oxid = oxid_in;
    bad_oxid.psa = (G_DUALSTRINGARRAY *)(void *)(boundary - 2);
    CHECK(pInternalRegisterWindowPropInterface(
        hwnd1, &std_in, &bad_oxid, TRUE, &bad_cookie) == G_E_INVALIDARG);

    /* psa payload straddling guard boundary. */
    uint16_t *trunc_psa = (uint16_t *)(void *)(boundary - 6);
    trunc_psa[0] = 8u; /* claims 16 payload bytes, only 2 bytes before NOACCESS */
    trunc_psa[1] = 0u;
    bad_oxid.psa = (G_DUALSTRINGARRAY *)(void *)trunc_psa;
    CHECK(pInternalRegisterWindowPropInterface(
        hwnd1, &std_in, &bad_oxid, TRUE, &bad_cookie) == G_E_INVALIDARG);

    CHECK(pInternalGetWindowPropInterface(
        hwnd1, G_WIP_COOKIE_BASE, FALSE, boundary - 8, &out_oxid) == G_E_INVALIDARG);
    CHECK(pInternalGetWindowPropInterface(
        hwnd1, G_WIP_COOKIE_BASE, FALSE, &out_std, boundary - 16) == G_E_INVALIDARG);

    CHECK(pDestroyWindow(hwnd1) == TRUE);
    CHECK(target.refs == 1);
    return 0;
}

static int test_dde_class_cache(
    HMODULE combase, HMODULE user32, BYTE *boundary) {
    GET(combase, fn_InternalCCGetClassInformationForDde, InternalCCGetClassInformationForDde);
    GET(combase, fn_InternalCCGetClassInformationFromKey, InternalCCGetClassInformationFromKey);
    GET(combase, fn_InternalCCSetDdeServerWindow, InternalCCSetDdeServerWindow);
    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(combase, fn_CoGetApartmentID, CoGetApartmentID);
    GET(combase, fn_CoRegisterClassObject, CoRegisterClassObject);
    GET(combase, fn_CoRevokeClassObject, CoRevokeClassObject);
    GET(combase, fn_CoSuspendClassObjects, CoSuspendClassObjects);
    GET(combase, fn_CoResumeClassObjects, CoResumeClassObjects);
    GET(user32, fn_CreateWindowExW, CreateWindowExW);
    GET(user32, fn_DestroyWindow, DestroyWindow);

    DWORD apt_id = 0;
    CHECK(pCoGetApartmentID(G_APTTYPE_CURRENT, &apt_id) == G_S_OK && apt_id != 0u);

    GuestFactory fac_multi = { &g_factory_vtbl, 1, 0 };
    DWORD cookie_multi = 0;
    CHECK(pCoRegisterClassObject(
        &G_CLSID_MULTI, &fac_multi, G_CLSCTX_LOCAL_SERVER, G_REGCLS_MULTIPLEUSE,
        &cookie_multi) == G_S_OK && cookie_multi != 0u);

    /* 1. ForDde without claiming factory (fClaimFactory = 0). */
    G_DDECLASSINFO info;
    memset(&info, 0, sizeof(info));
    info.dwContextMask = G_CLSCTX_INPROC_SERVER | G_CLSCTX_LOCAL_SERVER;
    info.fClaimFactory = 0;
    info.punk = (void *)(uintptr_t)0x5555;
    CHECK(pInternalCCGetClassInformationForDde(&G_CLSID_MULTI, &info) == TRUE);
    CHECK(info.dwContext == (G_CLSCTX_INPROC_SERVER | G_CLSCTX_LOCAL_SERVER));
    CHECK(info.dwFlags == 0u);
    CHECK(info.dwThreadId == apt_id);
    CHECK(info.dwRegistrationKey == cookie_multi);
    CHECK(info.punk == NULL);

    /* Context mask mismatch fails and clears punk. */
    info.dwContextMask = G_CLSCTX_REMOTE_SERVER;
    info.punk = (void *)(uintptr_t)0x6666;
    CHECK(pInternalCCGetClassInformationForDde(&G_CLSID_MULTI, &info) == FALSE);
    CHECK(info.punk == NULL);

    /* 2. FromKey claiming IClassFactory via unaligned DDECLASSINFO buffer. */
    BYTE dde_raw[sizeof(G_DDECLASSINFO) + 2];
    memset(dde_raw, 0xA5, sizeof(dde_raw));
    memset(&info, 0, sizeof(info));
    info.dwContextMask = G_CLSCTX_INPROC_SERVER | G_CLSCTX_LOCAL_SERVER;
    info.fClaimFactory = 1;
    info.dwRegistrationKey = cookie_multi;
    memcpy(dde_raw + 1, &info, sizeof(info));
    LONG refs_before = fac_multi.refs;
    CHECK(pInternalCCGetClassInformationFromKey(dde_raw + 1) == TRUE);
    CHECK(dde_raw[0] == 0xA5 && dde_raw[sizeof(dde_raw) - 1] == 0xA5);
    memcpy(&info, dde_raw + 1, sizeof(info));
    CHECK(info.dwContext == (G_CLSCTX_INPROC_SERVER | G_CLSCTX_LOCAL_SERVER));
    CHECK(info.dwThreadId == apt_id);
    CHECK(info.dwRegistrationKey == cookie_multi);
    CHECK(info.punk == (void *)&fac_multi);
    CHECK(fac_multi.refs == refs_before + 1 && fac_multi.qi_hits >= 1);
    call_release(info.punk);
    CHECK(fac_multi.refs == refs_before);

    /* 3. Suspend / Resume behavior. */
    CHECK(pCoSuspendClassObjects() == G_S_OK);
    info.dwContextMask = G_CLSCTX_LOCAL_SERVER;
    info.fClaimFactory = 1;
    info.dwRegistrationKey = cookie_multi;
    info.punk = (void *)(uintptr_t)0x7777;
    CHECK(pInternalCCGetClassInformationFromKey(&info) == FALSE);
    CHECK(info.punk == NULL);
    info.fClaimFactory = 0;
    CHECK(pInternalCCGetClassInformationFromKey(&info) == TRUE);
    CHECK(pCoResumeClassObjects() == G_S_OK);
    info.fClaimFactory = 1;
    CHECK(pInternalCCGetClassInformationFromKey(&info) == TRUE);
    CHECK(info.punk == (void *)&fac_multi);
    call_release(info.punk);

    /* 4. Apartment isolation: second STA thread must not see main STA's class object. */
    CrossAptArgs cargs;
    memset(&cargs, 0, sizeof(cargs));
    cargs.pCoInitializeEx = pCoInitializeEx;
    cargs.pCoUninitialize = pCoUninitialize;
    cargs.pForDde = pInternalCCGetClassInformationForDde;
    cargs.pFromKey = pInternalCCGetClassInformationFromKey;
    cargs.key = cookie_multi;
    HANDLE th = CreateThread(NULL, 0, cross_apt_thread, &cargs, 0, NULL);
    CHECK(th != NULL);
    CHECK(WaitForSingleObject(th, 10000) == WAIT_OBJECT_0);
    CloseHandle(th);
    CHECK(cargs.res_clsid == FALSE && cargs.punk_clsid == NULL);
    CHECK(cargs.res_key == FALSE && cargs.punk_key == NULL);

    /* 5. InternalCCSetDdeServerWindow: live HWND + WM_USER delivery on CoRevokeClassObject. */
    HWND srv_hwnd = pCreateWindowExW(
        0, L"ComWin110TestClass", L"DdeSrv", 0, 0, 0, 32, 32, NULL, NULL, NULL, NULL);
    CHECK(srv_hwnd != NULL);
    CHECK(pInternalCCSetDdeServerWindow(0u, srv_hwnd) == FALSE);
    CHECK(pInternalCCSetDdeServerWindow(0x77777u, srv_hwnd) == FALSE);
    CHECK(pInternalCCSetDdeServerWindow(cookie_multi, (HWND)(uintptr_t)0xDEAD0001ULL) == FALSE);
    CHECK(pInternalCCSetDdeServerWindow(cookie_multi, srv_hwnd) == TRUE);
    CHECK(pInternalCCSetDdeServerWindow(cookie_multi, NULL) == TRUE);
    CHECK(pInternalCCSetDdeServerWindow(cookie_multi, srv_hwnd) == TRUE);

    g_wm_user_count = 0;
    g_wm_user_last_hwnd = NULL;
    CHECK(pCoRevokeClassObject(cookie_multi) == G_S_OK);
    CHECK(g_wm_user_count == 1 && g_wm_user_last_hwnd == srv_hwnd);

    /* Revoked key & CLSID no longer found. */
    CHECK(pInternalCCSetDdeServerWindow(cookie_multi, srv_hwnd) == FALSE);
    memset(&info, 0, sizeof(info));
    info.dwContextMask = G_CLSCTX_INPROC_SERVER | G_CLSCTX_LOCAL_SERVER;
    info.dwRegistrationKey = cookie_multi;
    CHECK(pInternalCCGetClassInformationFromKey(&info) == FALSE);
    CHECK(pInternalCCGetClassInformationForDde(&G_CLSID_MULTI, &info) == FALSE);
    CHECK(pDestroyWindow(srv_hwnd) == TRUE);
    CHECK(fac_multi.refs == 1);

    /* 6. REGCLS_SINGLEUSE: claimed once, consumed on second query; destroyed DDE HWND not notified. */
    GuestFactory fac_single = { &g_factory_vtbl, 1, 0 };
    DWORD cookie_single = 0;
    CHECK(pCoRegisterClassObject(
        &G_CLSID_SINGLE, &fac_single, G_CLSCTX_LOCAL_SERVER, G_REGCLS_SINGLEUSE,
        &cookie_single) == G_S_OK && cookie_single != 0u);

    HWND srv_dead = pCreateWindowExW(
        0, L"ComWin110TestClass", L"DdeDead", 0, 0, 0, 32, 32, NULL, NULL, NULL, NULL);
    CHECK(srv_dead != NULL);
    CHECK(pInternalCCSetDdeServerWindow(cookie_single, srv_dead) == TRUE);
    CHECK(pDestroyWindow(srv_dead) == TRUE);

    memset(&info, 0, sizeof(info));
    info.dwContextMask = G_CLSCTX_LOCAL_SERVER;
    info.fClaimFactory = 1;
    CHECK(pInternalCCGetClassInformationForDde(&G_CLSID_SINGLE, &info) == TRUE);
    CHECK(info.dwRegistrationKey == cookie_single);
    CHECK(info.dwContext == G_CLSCTX_LOCAL_SERVER);
    CHECK(info.dwFlags == 0u);
    CHECK(info.punk == (void *)&fac_single);
    call_release(info.punk);

    /* Second claim fails because single-use slot was consumed. */
    info.punk = (void *)(uintptr_t)0x8888;
    CHECK(pInternalCCGetClassInformationFromKey(&info) == FALSE);
    CHECK(info.punk == NULL);

    g_wm_user_count = 0;
    CHECK(pCoRevokeClassObject(cookie_single) == G_S_OK);
    CHECK(g_wm_user_count == 0);
    CHECK(fac_single.refs == 1);

    /* 7. Error & guard-page checks (0x4000 stride). */
    CHECK(pInternalCCGetClassInformationForDde(NULL, &info) == FALSE);
    CHECK(pInternalCCGetClassInformationForDde(&G_CLSID_MULTI, NULL) == FALSE);
    CHECK(pInternalCCGetClassInformationFromKey(NULL) == FALSE);
    memset(&info, 0, sizeof(info));
    info.dwRegistrationKey = 0u;
    CHECK(pInternalCCGetClassInformationFromKey(&info) == FALSE);

    CHECK(pInternalCCGetClassInformationForDde((const GUID *)(const void *)(boundary - 4), &info) == FALSE);
    CHECK(pInternalCCGetClassInformationForDde(&G_CLSID_MULTI, boundary - 8) == FALSE);
    CHECK(pInternalCCGetClassInformationFromKey(boundary - 8) == FALSE);

    return 0;
}

int main(void) {
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    CHECK(combase != NULL && ole32 != NULL && user32 != NULL);

    GET(combase, fn_InternalCCGetClassInformationForDde, InternalCCGetClassInformationForDde);
    GET(combase, fn_InternalCCGetClassInformationFromKey, InternalCCGetClassInformationFromKey);
    GET(combase, fn_InternalCCSetDdeServerWindow, InternalCCSetDdeServerWindow);
    GET(combase, fn_CoInitializeEx, CoInitializeEx);
    GET(combase, fn_CoUninitialize, CoUninitialize);
    GET(user32, fn_RegisterClassExW, RegisterClassExW);
    GET(user32, fn_DefWindowProcW, DefWindowProcW);
    g_pDefWindowProcW = pDefWindowProcW;

    /* Before COM init, DDE class-cache exports must return FALSE. */
    G_DDECLASSINFO pre;
    memset(&pre, 0, sizeof(pre));
    pre.dwContextMask = G_CLSCTX_LOCAL_SERVER;
    pre.dwRegistrationKey = 1u;
    CHECK(pInternalCCGetClassInformationForDde(&G_CLSID_MULTI, &pre) == FALSE);
    CHECK(pInternalCCGetClassInformationFromKey(&pre) == FALSE);
    CHECK(pInternalCCSetDdeServerWindow(1u, NULL) == FALSE);

    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = dde_test_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"ComWin110TestClass";
    CHECK(pRegisterClassExW(&wc) != 0);

    /* Two-page guard allocation at 0x4000 stride: page 0 RW, page 1 NOACCESS. */
    BYTE *guard_pages = (BYTE *)VirtualAlloc(
        NULL, G_GUARD_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    DWORD old_prot = 0u;
    BYTE *boundary = guard_pages + G_GUARD_STRIDE;
    CHECK(VirtualProtect(boundary, G_GUARD_STRIDE, PAGE_NOACCESS, &old_prot) == TRUE);

    CHECK(pCoInitializeEx(NULL, G_COINIT_STA) == G_S_OK);
    if (test_window_prop_interface(combase, ole32, user32, boundary) != 0) return 1;
    if (test_dde_class_cache(combase, user32, boundary) != 0) return 1;
    pCoUninitialize();

    CHECK(VirtualFree(guard_pages, 0u, MEM_RELEASE) == TRUE);
    CHECK(FreeLibrary(user32) == TRUE);
    CHECK(FreeLibrary(ole32) == TRUE);
    CHECK(FreeLibrary(combase) == TRUE);
    puts("PASS zero_comwin110");
    return 0;
}
