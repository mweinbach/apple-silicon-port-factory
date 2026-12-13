// Query a process-registered guest factory. No installation, DLL activation
// or transport is permitted. Revocation inside QI checks registry lifetimes.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <urlmon.h>
#ifndef INET_E_CODE_INSTALL_SUPPRESSED
#define INET_E_CODE_INSTALL_SUPPRESSED ((HRESULT)0x800c0400)
#endif
#define BIND(mod, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(mod, #sym); \
    CHECK(p##sym)
static GUID local = {0x62745ce6, 0x6972, 0x4651, {0x95, 0x15, 0x18, 0x66, 0x24, 0x3c, 0x9e, 0x45}};
static const GUID factory_iid = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID empty = {0};
static ULONG refs = 1;
static DWORD cookie;
static unsigned revoke_in_query, created;
static __typeof__(&CoRevokeClassObject) revoke_class;
static ULONG STDMETHODCALLTYPE retain(IClassFactory *self) {
    (void)self;
    return ++refs;
}
static ULONG STDMETHODCALLTYPE release(IClassFactory *self) {
    (void)self;
    return --refs;
}
static HRESULT STDMETHODCALLTYPE query(IClassFactory *self, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 > 1)
        return E_NOINTERFACE;
    if (revoke_in_query) {
        revoke_in_query = 0;
        if (revoke_class(cookie) != S_OK || refs < 2)
            return E_FAIL;
    }
    *out = self;
    retain(self);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE create(IClassFactory *self, IUnknown *outer, REFIID iid, void **out) {
    (void)self;
    (void)outer;
    (void)iid;
    *out = NULL;
    ++created;
    return E_NOTIMPL;
}
static HRESULT STDMETHODCALLTYPE lock_server(IClassFactory *self, BOOL lock) {
    (void)self;
    (void)lock;
    ++created;
    return E_NOTIMPL;
}
static IClassFactoryVtbl table = {query, retain, release, create, lock_server};

int main(void) {
    HMODULE url = LoadLibraryW(L"urlmon.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(url && ole);
    BIND(url, CoGetClassObjectFromURL);
    BIND(url, RegisterMediaTypeClass);
    BIND(ole, CoRegisterClassObject);
    BIND(ole, CoRevokeClassObject);
    BIND(ole, CreateBindCtx);
    revoke_class = pCoRevokeClassObject;
    IBindCtx *bc = NULL;
    CHECK(pCreateBindCtx(0, &bc) == S_OK && bc);
    IClassFactory server = {&table};
    LPCSTR mime = "application/x-urlmon-guest-factory";
    LPCWSTR type = L"application/x-urlmon-guest-factory";
    LPCWSTR location = L"https://components.invalid/unused.cab";
    CHECK(pRegisterMediaTypeClass(bc, 1, &mime, &local, 0) == S_OK);
    void *result = &server;
    CHECK(pCoGetClassObjectFromURL(&local, location, 0, 0, type, bc, CLSCTX_INPROC_SERVER, NULL, &factory_iid,
                                   &result) == INET_E_CODE_INSTALL_SUPPRESSED &&
          !result);
    CHECK(pCoRegisterClassObject(&local, (IUnknown *)&server, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE,
                                 &cookie) == S_OK &&
          cookie && refs == 2);
    CHECK(pCoGetClassObjectFromURL(&local, location, 1, 0, type, bc, CLSCTX_INPROC_SERVER, NULL, &factory_iid,
                                   &result) == INET_E_CODE_INSTALL_SUPPRESSED &&
          !result);
    CHECK(pCoGetClassObjectFromURL(&local, location, 0, 0, type, bc, CLSCTX_REMOTE_SERVER, NULL, &factory_iid,
                                   &result) == E_NOINTERFACE &&
          !result);
    CHECK(pCoGetClassObjectFromURL(&local, location, 0, 0, type, bc, CLSCTX_INPROC_SERVER, NULL, &local,
                                   &result) == E_NOINTERFACE &&
          !result);
    CHECK(pCoGetClassObjectFromURL(&local, location, 0, 0, type, bc, CLSCTX_INPROC_SERVER, NULL, &factory_iid,
                                   &result) == S_OK &&
          result == &server && refs == 3);
    IClassFactory_Release((IClassFactory *)result);
    revoke_in_query = 1;
    CHECK(pCoGetClassObjectFromURL(&empty, location, 0, 0, type, bc, CLSCTX_INPROC_SERVER, NULL, &factory_iid,
                                   &result) == S_OK &&
          result == &server && !revoke_in_query && refs == 2);
    IClassFactory_Release((IClassFactory *)result);
    CHECK(pCoGetClassObjectFromURL(&empty, location, 0, 0, type, bc, CLSCTX_INPROC_SERVER, NULL, &factory_iid,
                                   &result) == INET_E_CODE_INSTALL_SUPPRESSED &&
          !result);
    CHECK(refs == 1 && !created && !IBindCtx_Release(bc));
    CHECK(FreeLibrary(ole) && FreeLibrary(url));
    puts("PASS urlmon_factory");
    return 0;
}
