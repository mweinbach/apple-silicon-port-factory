// Win64 guest test for verified Media Foundation and quartz proxy exports:
// quartz.dll!GetProxyDllInfo, mf.dll!MFCreateCredentialCache,
// mf.dll!MFCreatePMPServer, mf.dll!MFCreatePMPMediaSession,
// mfplat.dll!MFGetMFTMerit.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <mfobjects.h>

typedef void (WINAPI *pfn_GetProxyDllInfo)(const void ***files, const CLSID **clsid);
typedef HRESULT (WINAPI *pfn_DllGetClassObject)(REFCLSID, REFIID, void **);
typedef HRESULT (WINAPI *pfn_MFCreateCredentialCache)(void **ppCache);
typedef HRESULT (WINAPI *pfn_MFCreatePMPServer)(DWORD flags, void **ppServer);
typedef HRESULT (WINAPI *pfn_MFCreatePMPMediaSession)(
    DWORD flags, IMFAttributes *cfg, void **ppSession, void **ppEnabler);
typedef HRESULT (WINAPI *pfn_MFCreateAttributes)(IMFAttributes **ppAttrs, UINT32 initial);
typedef HRESULT (WINAPI *pfn_MFGetMFTMerit)(
    IUnknown *pMFT, UINT32 cbVerifier, const BYTE *verifier, DWORD *merit);

// COM vtable definitions matching mfidl.h / rpcproxy.h / mftransform.idl.
typedef struct IPSFactoryBufferMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *CreateProxy)(void *, IUnknown *, REFIID, void **, void **);
    HRESULT (STDMETHODCALLTYPE *CreateStub)(void *, REFIID, IUnknown *, void **);
} IPSFactoryBufferMiniVtbl;
typedef struct { const IPSFactoryBufferMiniVtbl *lpVtbl; } IPSFactoryBufferMini;

typedef struct IMFNetCredentialVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *SetUser)(void *, const BYTE *, DWORD, BOOL);
    HRESULT (STDMETHODCALLTYPE *SetPassword)(void *, const BYTE *, DWORD, BOOL);
    HRESULT (STDMETHODCALLTYPE *GetUser)(void *, BYTE *, DWORD *, BOOL);
    HRESULT (STDMETHODCALLTYPE *GetPassword)(void *, BYTE *, DWORD *, BOOL);
    HRESULT (STDMETHODCALLTYPE *LoggedOnUser)(void *, BOOL *);
} IMFNetCredentialVtbl;
typedef struct { const IMFNetCredentialVtbl *lpVtbl; } IMFNetCredentialObj;

typedef struct IMFNetCredentialCacheVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetCredential)(
        void *, LPCWSTR, LPCWSTR, DWORD, IMFNetCredentialObj **, DWORD *);
    HRESULT (STDMETHODCALLTYPE *SetGood)(void *, IMFNetCredentialObj *, BOOL);
    HRESULT (STDMETHODCALLTYPE *SetUserOptions)(void *, IMFNetCredentialObj *, DWORD);
} IMFNetCredentialCacheVtbl;
typedef struct { const IMFNetCredentialCacheVtbl *lpVtbl; } IMFNetCredentialCacheObj;

typedef struct IMFPMPServerMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *LockProcess)(void *);
    HRESULT (STDMETHODCALLTYPE *UnlockProcess)(void *);
    HRESULT (STDMETHODCALLTYPE *CreateObjectByCLSID)(void *, REFCLSID, REFIID, void **);
} IMFPMPServerMiniVtbl;
typedef struct { const IMFPMPServerMiniVtbl *lpVtbl; } IMFPMPServerMini;

typedef struct IMFGetServiceMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *GetService)(void *, REFGUID, REFIID, void **);
} IMFGetServiceMiniVtbl;
typedef struct { const IMFGetServiceMiniVtbl *lpVtbl; } IMFGetServiceMini;

typedef struct IMFMediaSessionMiniVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    void *slots_3_to_12[10];
    HRESULT (STDMETHODCALLTYPE *Shutdown)(void *);
} IMFMediaSessionMiniVtbl;
typedef struct { const IMFMediaSessionMiniVtbl *lpVtbl; } IMFMediaSessionMini;

// Minimal guest-side IMFTransform exposing GetAttributes (slot 8).
static const GUID G_IID_IUnknown =
    {0x00000000, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID G_IID_IMFTransform =
    {0xbf94c121, 0x5b05, 0x4e6f, {0x80, 0x00, 0xba, 0x59, 0x89, 0x61, 0x41, 0x4d}};
static const GUID G_MFT_CODEC_MERIT_Attribute =
    {0x88a7cb15, 0x7b07, 0x4a34, {0x91, 0x28, 0xe6, 0x4c, 0x67, 0x03, 0xc4, 0xd3}};
static const GUID G_CLSID_QuartzPSFactory =
    {0x670d1d20, 0xa068, 0x11d0, {0xb3, 0xf0, 0x00, 0xaa, 0x00, 0x37, 0x61, 0xc5}};
static const GUID G_IID_IPSFactoryBuffer =
    {0xd5f569d0, 0x593b, 0x101a, {0xb5, 0x69, 0x08, 0x00, 0x2b, 0x2d, 0xbf, 0x7a}};
static const GUID G_IID_IBaseFilter =
    {0x56a86895, 0x0ad4, 0x11ce, {0xb0, 0x3a, 0x00, 0x20, 0xaf, 0x0b, 0xa7, 0x70}};
static const GUID G_IID_IMFNetCredentialCache =
    {0x5b87ef6c, 0x7ed8, 0x434f, {0xba, 0x0e, 0x18, 0x4f, 0xac, 0x16, 0x28, 0xd1}};
static const GUID G_IID_IMFNetCredential =
    {0x5b87ef6a, 0x7ed8, 0x434f, {0xba, 0x0e, 0x18, 0x4f, 0xac, 0x16, 0x28, 0xd1}};
static const GUID G_IID_IMFPMPServer =
    {0x994e23af, 0x1cc2, 0x493c, {0xb9, 0xfa, 0x46, 0xf1, 0xcb, 0x04, 0x0f, 0xa4}};
static const GUID G_MF_PMP_SERVER_CONTEXT =
    {0x2f00c910, 0xd2cf, 0x4278, {0x8b, 0x6a, 0xd0, 0x77, 0xfa, 0xc3, 0xa2, 0x5f}};
static const GUID G_MF_SESSION_SERVER_CONTEXT =
    {0xafe5b291, 0x50fa, 0x46e8, {0xb9, 0xbe, 0x0c, 0x0c, 0x3c, 0xe4, 0xb3, 0xa5}};
static const GUID G_IID_IMFGetService =
    {0xfa993888, 0x4383, 0x415a, {0xa9, 0x30, 0xdd, 0x47, 0x2a, 0x8c, 0xf6, 0xf7}};
static const GUID G_IID_IMFAttributes =
    {0x2cd2d921, 0xc447, 0x44a7, {0xa1, 0x3c, 0x4a, 0xda, 0xbf, 0xc2, 0x47, 0xe3}};
static const GUID G_CLSID_FilterGraph =
    {0xe436ebb3, 0x524f, 0x11ce, {0x9f, 0x53, 0x00, 0x20, 0xaf, 0x0b, 0xa7, 0x70}};

typedef struct GuestMftVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, REFIID, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    HRESULT (STDMETHODCALLTYPE *Stub3)(void *);
    HRESULT (STDMETHODCALLTYPE *Stub4)(void *);
    HRESULT (STDMETHODCALLTYPE *Stub5)(void *);
    HRESULT (STDMETHODCALLTYPE *Stub6)(void *);
    HRESULT (STDMETHODCALLTYPE *Stub7)(void *);
    HRESULT (STDMETHODCALLTYPE *GetAttributes)(void *, IMFAttributes **);
} GuestMftVtbl;

typedef struct GuestMft {
    const GuestMftVtbl *lpVtbl;
    LONG refs;
    IMFAttributes *attrs;
} GuestMft;

static HRESULT STDMETHODCALLTYPE guest_mft_qi(void *iface, REFIID riid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (!riid) return E_INVALIDARG;
    if (memcmp(riid, &G_IID_IUnknown, sizeof(GUID)) == 0 ||
        memcmp(riid, &G_IID_IMFTransform, sizeof(GUID)) == 0) {
        GuestMft *self = (GuestMft *)iface;
        InterlockedIncrement(&self->refs);
        *out = iface;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE guest_mft_addref(void *iface) {
    GuestMft *self = (GuestMft *)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

static ULONG STDMETHODCALLTYPE guest_mft_release(void *iface) {
    GuestMft *self = (GuestMft *)iface;
    return (ULONG)InterlockedDecrement(&self->refs);
}

static HRESULT STDMETHODCALLTYPE guest_mft_notimpl(void *iface) {
    (void)iface;
    return E_NOTIMPL;
}

static HRESULT STDMETHODCALLTYPE guest_mft_get_attrs(void *iface, IMFAttributes **out) {
    GuestMft *self = (GuestMft *)iface;
    if (!out) return E_POINTER;
    *out = self->attrs;
    if (self->attrs) {
        IMFAttributes_AddRef(self->attrs);
    }
    return S_OK;
}

static const GuestMftVtbl GUEST_MFT_VTBL = {
    guest_mft_qi,
    guest_mft_addref,
    guest_mft_release,
    guest_mft_notimpl,
    guest_mft_notimpl,
    guest_mft_notimpl,
    guest_mft_notimpl,
    guest_mft_notimpl,
    guest_mft_get_attrs,
};

static int test_quartz_proxy(void) {
    HMODULE q = LoadLibraryW(L"quartz.dll");
    CHECK(q != NULL);
    pfn_GetProxyDllInfo info = (pfn_GetProxyDllInfo)(void *)GetProcAddress(q, "GetProxyDllInfo");
    pfn_DllGetClassObject dgco = (pfn_DllGetClassObject)(void *)GetProcAddress(q, "DllGetClassObject");
    CHECK(info != NULL && dgco != NULL);

    info(NULL, NULL);

    uint8_t raw[18];
    memset(raw, 0xA5, sizeof(raw));
    info((const void ***)(raw + 1), (const CLSID **)(raw + 9));
    CHECK(raw[0] == 0xA5 && raw[17] == 0xA5);

    const void **files = NULL;
    const CLSID *clsid = NULL;
    memcpy(&files, raw + 1, sizeof(files));
    memcpy(&clsid, raw + 9, sizeof(clsid));
    CHECK(files != NULL && clsid != NULL);
    CHECK(*files == NULL);
    CHECK(memcmp(clsid, &G_CLSID_QuartzPSFactory, sizeof(GUID)) == 0);

    IPSFactoryBufferMini *factory = NULL;
    CHECK(dgco(clsid, &G_IID_IPSFactoryBuffer, (void **)&factory) == S_OK);
    CHECK(factory != NULL);

    void *proxy = (void *)0x1;
    void *iface = (void *)0x1;
    CHECK(factory->lpVtbl->CreateProxy(factory, NULL, &G_IID_IBaseFilter, &proxy, &iface) == E_NOINTERFACE);
    CHECK(proxy == NULL && iface == NULL);

    void *stub = (void *)0x1;
    CHECK(factory->lpVtbl->CreateStub(factory, &G_IID_IBaseFilter, NULL, &stub) == E_NOINTERFACE);
    CHECK(stub == NULL);
    factory->lpVtbl->Release(factory);
    return 0;
}

static int test_mf_credential_cache(HMODULE mf) {
    pfn_MFCreateCredentialCache create_cache =
        (pfn_MFCreateCredentialCache)(void *)GetProcAddress(mf, "MFCreateCredentialCache");
    CHECK(create_cache != NULL);
    CHECK(create_cache(NULL) == E_POINTER);

    uint8_t raw_cache[10];
    memset(raw_cache, 0x5A, sizeof(raw_cache));
    CHECK(create_cache((void **)(raw_cache + 1)) == S_OK);
    CHECK(raw_cache[0] == 0x5A && raw_cache[9] == 0x5A);

    IMFNetCredentialCacheObj *cache = NULL;
    memcpy(&cache, raw_cache + 1, sizeof(cache));
    CHECK(cache != NULL);

    void *qi_out = NULL;
    CHECK(cache->lpVtbl->QueryInterface(cache, &G_IID_IMFNetCredentialCache, &qi_out) == S_OK);
    CHECK(qi_out == (void *)cache);
    cache->lpVtbl->Release(cache);

    IMFNetCredentialObj *cred = (IMFNetCredentialObj *)0x1;
    DWORD req = 0xFFFF;
    CHECK(cache->lpVtbl->GetCredential(cache, NULL, L"Realm", 0, &cred, &req) == E_INVALIDARG);
    CHECK(cred == NULL && req == 0);
    CHECK(cache->lpVtbl->GetCredential(cache, L"https://example.invalid/a", NULL, 0, NULL, &req) == E_POINTER);

    uint8_t req_raw[6];
    memset(req_raw, 0x77, sizeof(req_raw));
    CHECK(cache->lpVtbl->GetCredential(
        cache, L"https://example.invalid/live.asf", L"RealmA", 0x4, &cred, (DWORD *)(req_raw + 1)) == S_OK);
    CHECK(cred != NULL);
    CHECK(req_raw[0] == 0x77 && req_raw[5] == 0x77);
    memcpy(&req, req_raw + 1, sizeof(req));
    CHECK(req == 0x1); // REQUIRE_PROMPT

    void *cred_qi = NULL;
    CHECK(cred->lpVtbl->QueryInterface(cred, &G_IID_IMFNetCredential, &cred_qi) == S_OK);
    CHECK(cred_qi == (void *)cred);
    cred->lpVtbl->Release(cred);

    BOOL logged = FALSE;
    CHECK(cred->lpVtbl->LoggedOnUser(cred, &logged) == S_OK && logged == TRUE);

    const WCHAR user[] = L"alice";
    const WCHAR pass[] = L"pw123";
    CHECK(cred->lpVtbl->SetUser(cred, (const BYTE *)user, sizeof(user), FALSE) == S_OK);
    CHECK(cred->lpVtbl->SetPassword(cred, (const BYTE *)pass, sizeof(pass), FALSE) == S_OK);
    CHECK(cred->lpVtbl->LoggedOnUser(cred, &logged) == S_OK && logged == FALSE);

    DWORD sz = 0;
    CHECK(cred->lpVtbl->GetUser(cred, NULL, &sz, TRUE) == E_NOTIMPL);
    CHECK(cred->lpVtbl->GetUser(cred, NULL, &sz, FALSE) == S_OK);
    CHECK(sz == sizeof(user));

    BYTE tiny[4];
    DWORD small_sz = sizeof(tiny);
    CHECK(cred->lpVtbl->GetUser(cred, tiny, &small_sz, FALSE) == (HRESULT)0x8007007A);
    CHECK(small_sz == sizeof(user));

    BYTE out_user[sizeof(user) + 2];
    DWORD got_sz = sizeof(user);
    CHECK(cred->lpVtbl->GetUser(cred, out_user + 1, &got_sz, FALSE) == S_OK);
    CHECK(got_sz == sizeof(user) && memcmp(out_user + 1, user, sizeof(user)) == 0);

    CHECK(cache->lpVtbl->SetGood(cache, cred, TRUE) == S_OK);
    CHECK(cache->lpVtbl->SetUserOptions(cache, cred, 0x1 | 0x4) == S_OK);
    CHECK(cache->lpVtbl->SetUserOptions(cache, cred, 0x80) == E_INVALIDARG);

    IMFNetCredentialObj *cached = NULL;
    DWORD req2 = 0;
    CHECK(cache->lpVtbl->GetCredential(
        cache, L"HTTPS://EXAMPLE.INVALID/LIVE.ASF", L"realma", 0x2, &cached, &req2) == S_OK);
    CHECK(cached == cred && req2 == 0x2); // REQUIRE_SAVE_SELECTED
    cached->lpVtbl->Release(cached);

    CHECK(cache->lpVtbl->SetUserOptions(cache, cred, 0x2) == S_OK); // DONT_CACHE
    CHECK(cache->lpVtbl->SetGood(cache, cred, TRUE) == (HRESULT)0xC00D36D5); // MF_E_NOT_FOUND

    CHECK(cred->lpVtbl->Release(cred) == 0);
    CHECK(cache->lpVtbl->Release(cache) == 0);
    return 0;
}

static int test_mf_pmp(HMODULE mf, pfn_MFCreateAttributes create_attrs) {
    pfn_MFCreatePMPServer create_srv =
        (pfn_MFCreatePMPServer)(void *)GetProcAddress(mf, "MFCreatePMPServer");
    pfn_MFCreatePMPMediaSession create_sess =
        (pfn_MFCreatePMPMediaSession)(void *)GetProcAddress(mf, "MFCreatePMPMediaSession");
    CHECK(create_srv != NULL && create_sess != NULL);

    void *srv_raw = (void *)0x1;
    CHECK(create_srv(0x2, NULL) == E_POINTER);
    CHECK(create_srv(0, &srv_raw) == E_NOTIMPL && srv_raw == NULL);
    CHECK(create_srv(0x1, &srv_raw) == E_NOTIMPL);
    CHECK(create_srv(0x80, &srv_raw) == E_INVALIDARG);

    uint8_t raw[10];
    memset(raw, 0x33, sizeof(raw));
    CHECK(create_srv(0x2, (void **)(raw + 1)) == S_OK);
    CHECK(raw[0] == 0x33 && raw[9] == 0x33);
    IMFPMPServerMini *srv = NULL;
    memcpy(&srv, raw + 1, sizeof(srv));
    CHECK(srv != NULL);

    CHECK(srv->lpVtbl->UnlockProcess(srv) == E_UNEXPECTED);
    CHECK(srv->lpVtbl->LockProcess(srv) == S_OK);
    CHECK(srv->lpVtbl->UnlockProcess(srv) == S_OK);
    CHECK(srv->lpVtbl->UnlockProcess(srv) == E_UNEXPECTED);

    IUnknown *fg = NULL;
    CHECK(srv->lpVtbl->CreateObjectByCLSID(srv, &G_CLSID_FilterGraph, &G_IID_IUnknown, (void **)&fg) == S_OK);
    CHECK(fg != NULL);
    IUnknown_Release(fg);

    void *enabler = (void *)0x1;
    void *sess_raw = (void *)0x1;
    CHECK(create_sess(0, NULL, &sess_raw, &enabler) == E_NOTIMPL);
    CHECK(sess_raw == NULL && enabler == NULL);

    IMFAttributes *cfg = NULL;
    CHECK(create_attrs(&cfg, 1) == S_OK && cfg != NULL);
    CHECK(IMFAttributes_SetUnknown(cfg, &G_MF_SESSION_SERVER_CONTEXT, (IUnknown *)srv) == S_OK);

    enabler = (void *)0x1;
    IMFMediaSessionMini *sess = NULL;
    CHECK(create_sess(0x2, cfg, (void **)&sess, &enabler) == S_OK);
    CHECK(sess != NULL && enabler == NULL);

    IMFGetServiceMini *gs = NULL;
    CHECK(sess->lpVtbl->QueryInterface(sess, &G_IID_IMFGetService, (void **)&gs) == S_OK);
    IMFPMPServerMini *got_srv = NULL;
    CHECK(gs->lpVtbl->GetService(gs, &G_MF_PMP_SERVER_CONTEXT, &G_IID_IMFPMPServer, (void **)&got_srv) == S_OK);
    CHECK(got_srv == srv);
    got_srv->lpVtbl->Release(got_srv);

    CHECK(gs->lpVtbl->GetService(gs, &G_MF_PMP_SERVER_CONTEXT, &G_IID_IMFAttributes, (void **)&got_srv) == E_NOINTERFACE);
    CHECK(sess->lpVtbl->Shutdown(sess) == S_OK);
    CHECK(gs->lpVtbl->GetService(gs, &G_MF_PMP_SERVER_CONTEXT, &G_IID_IMFPMPServer, (void **)&got_srv) == (HRESULT)0xC00D3E85);

    gs->lpVtbl->Release(gs);
    sess->lpVtbl->Release(sess);
    IMFAttributes_Release(cfg);
    CHECK(srv->lpVtbl->Release(srv) == 0);
    return 0;
}

static int test_mfplat_merit(HMODULE mfplat, pfn_MFCreateAttributes create_attrs) {
    pfn_MFGetMFTMerit get_merit =
        (pfn_MFGetMFTMerit)(void *)GetProcAddress(mfplat, "MFGetMFTMerit");
    CHECK(get_merit != NULL);

    DWORD merit = 0xDEADBEEF;
    CHECK(get_merit(NULL, 0, NULL, NULL) == E_POINTER);
    CHECK(get_merit(NULL, 0, NULL, &merit) == E_POINTER && merit == 0);

    IMFAttributes *attrs = NULL;
    CHECK(create_attrs(&attrs, 1) == S_OK && attrs != NULL);
    CHECK(get_merit((IUnknown *)attrs, 0, NULL, &merit) == (HRESULT)0xC00D36E6); // MF_E_ATTRIBUTENOTFOUND

    CHECK(IMFAttributes_SetUINT32(attrs, &G_MFT_CODEC_MERIT_Attribute, 0x13572468) == S_OK);
    BYTE verifier[4] = {1, 2, 3, 4};
    CHECK(get_merit((IUnknown *)attrs, 4, NULL, &merit) == E_INVALIDARG);
    CHECK(get_merit((IUnknown *)attrs, 4, verifier, &merit) == E_NOTIMPL);

    uint8_t raw[6];
    memset(raw, 0x88, sizeof(raw));
    CHECK(get_merit((IUnknown *)attrs, 0, NULL, (DWORD *)(raw + 1)) == S_OK);
    CHECK(raw[0] == 0x88 && raw[5] == 0x88);
    memcpy(&merit, raw + 1, sizeof(merit));
    CHECK(merit == 0x13572468);

    GuestMft mft = { &GUEST_MFT_VTBL, 1, attrs };
    merit = 0;
    CHECK(get_merit((IUnknown *)&mft, 0, NULL, &merit) == S_OK);
    CHECK(merit == 0x13572468 && mft.refs == 1);

    IMFAttributes_Release(attrs);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mf = LoadLibraryW(L"mf.dll");
    HMODULE mfplat = LoadLibraryW(L"mfplat.dll");
    CHECK(mf != NULL && mfplat != NULL);
    pfn_MFCreateAttributes create_attrs =
        (pfn_MFCreateAttributes)(void *)GetProcAddress(mfplat, "MFCreateAttributes");
    CHECK(create_attrs != NULL);

    if (test_quartz_proxy() != 0) return 1;
    if (test_mf_credential_cache(mf) != 0) return 1;
    if (test_mf_pmp(mf, create_attrs) != 0) return 1;
    if (test_mfplat_merit(mfplat, create_attrs) != 0) return 1;

    puts("PASS media");
    return 0;
}
