// No browser, network or live security policy. The custom site is entirely guest-owned.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <urlmon.h>
#include <servprov.h>

static IInternetSecurityManager *base;
static IUri *identity;
static IInternetSecurityManagerEx2 custom;
static IServiceProvider provider;
static IInternetSecurityMgrSite site;
static ULONG site_refs = 1, manager_refs = 1, calls;
static unsigned scenario;
static const WCHAR target[] = L"https://offline.invalid/";

static ULONG STDMETHODCALLTYPE site_add(IInternetSecurityMgrSite *self) {
    (void)self;
    return ++site_refs;
}
static ULONG STDMETHODCALLTYPE site_release(IInternetSecurityMgrSite *self) {
    (void)self;
    return --site_refs;
}
static HRESULT STDMETHODCALLTYPE site_query(IInternetSecurityMgrSite *self, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 == 0x6d5140c1)
        *out = &provider;
    else if (!iid->Data1 || iid->Data1 == 0x79eac9ed)
        *out = self;
    else
        return E_NOINTERFACE;
    ++site_refs;
    return S_OK;
}
static IInternetSecurityMgrSiteVtbl site_methods = {
    .QueryInterface = site_query, .AddRef = site_add, .Release = site_release};
static IInternetSecurityMgrSite site = {&site_methods};

static ULONG STDMETHODCALLTYPE provider_add(IServiceProvider *self) {
    (void)self;
    return ++site_refs;
}
static ULONG STDMETHODCALLTYPE provider_release(IServiceProvider *self) {
    (void)self;
    return --site_refs;
}
static HRESULT STDMETHODCALLTYPE provider_query(IServiceProvider *self, REFIID iid, void **out) {
    (void)self;
    return site_query(&site, iid, out);
}
static HRESULT STDMETHODCALLTYPE get_manager(IServiceProvider *self, REFGUID id, REFIID iid, void **out) {
    (void)self;
    *out = NULL;
    if (id->Data1 != 0x79eac9ee || iid->Data1 != 0x79eac9ee)
        return E_NOINTERFACE;
    *out = &custom;
    ++manager_refs;
    return S_OK;
}
static IServiceProviderVtbl services = {provider_query, provider_add, provider_release, get_manager};
static IServiceProvider provider = {&services};

static ULONG STDMETHODCALLTYPE add(IInternetSecurityManagerEx2 *self) {
    (void)self;
    return ++manager_refs;
}
static ULONG STDMETHODCALLTYPE release(IInternetSecurityManagerEx2 *self) {
    (void)self;
    return --manager_refs;
}
static HRESULT STDMETHODCALLTYPE query(IInternetSecurityManagerEx2 *self, REFIID iid, void **out) {
    *out = NULL;
    if (iid->Data1 && iid->Data1 != 0x79eac9ee && iid->Data1 != 0xf164edf1 && iid->Data1 != 0xf1e50292)
        return E_NOINTERFACE;
    *out = self;
    add(self);
    return S_OK;
}
static HRESULT decide(DWORD action, BYTE *policy, DWORD bytes, BYTE *context, DWORD length, DWORD flags,
                      DWORD_PTR reserved, DWORD *returned) {
    if (action != URLACTION_FEATURE_ZONE_ELEVATION || !policy || bytes != 4 || !context || length != 1 ||
        *context != 0x71 || flags != PUAF_NOUI || reserved || !returned || manager_refs != 3 ||
        site_refs != 2)
        return E_INVALIDARG;
    ++calls;
    *returned = PUAFOUT_ISLOCKZONEPOLICY;
    DWORD value = scenario == 1 || scenario == 5 ? URLPOLICY_DISALLOW : URLPOLICY_ALLOW;
    if (scenario != 4)
        memcpy(policy, &value, sizeof(value));
    if (scenario == 2)
        return E_ABORT;
    if (scenario == 3)
        return INET_E_DEFAULT_ACTION;
    if (scenario == 5 &&
        (IInternetSecurityManager_SetSecuritySite(base, NULL) != S_OK || manager_refs != 3 || site_refs != 2))
        return E_FAIL;
    return value == URLPOLICY_ALLOW ? S_OK : S_FALSE;
}
static HRESULT STDMETHODCALLTYPE text_action(IInternetSecurityManagerEx2 *self, LPCWSTR url, DWORD action,
                                             BYTE *policy, DWORD bytes, BYTE *ctx, DWORD size, DWORD flags,
                                             DWORD reserved, DWORD *out) {
    if (self != &custom || !url || wcscmp(url, target))
        return E_INVALIDARG;
    return decide(action, policy, bytes, ctx, size, flags, reserved, out);
}
static HRESULT STDMETHODCALLTYPE uri_action(IInternetSecurityManagerEx2 *self, IUri *uri, DWORD action,
                                            BYTE *policy, DWORD bytes, BYTE *ctx, DWORD size, DWORD flags,
                                            DWORD_PTR reserved, DWORD *out) {
    if (self != &custom || uri != identity)
        return E_INVALIDARG;
    return decide(action, policy, bytes, ctx, size, flags, reserved, out);
}
static IInternetSecurityManagerEx2Vtbl methods = {.QueryInterface = query,
                                                  .AddRef = add,
                                                  .Release = release,
                                                  .ProcessUrlActionEx = text_action,
                                                  .ProcessUrlActionEx2 = uri_action};
static IInternetSecurityManagerEx2 custom = {&methods};

int main(void) {
    HMODULE module = LoadLibraryW(L"urlmon.dll");
    CHECK(module);
    __typeof__(&CoInternetCreateSecurityManager) create =
        (void *)GetProcAddress(module, "CoInternetCreateSecurityManager");
    __typeof__(&CreateUri) make_uri = (void *)GetProcAddress(module, "CreateUri");
    CHECK(create && make_uri && create(NULL, &base, 0) == S_OK && base);
    CHECK(make_uri(target, 0, 0, &identity) == S_OK && identity);
    const IID ex2 = {0xf1e50292, 0xa795, 0x4117, {0x8e, 9, 0x2b, 0x56, 0x0a, 0x72, 0xac, 0x60}};
    IInternetSecurityManagerEx2 *manager = NULL;
    CHECK(IInternetSecurityManager_QueryInterface(base, &ex2, (void **)&manager) == S_OK && manager);
    const HRESULT expected[] = {S_OK, S_FALSE, E_ABORT, E_NOTIMPL, E_FAIL, S_FALSE};
    BYTE context = 0x71;
    for (unsigned use_uri = 0; use_uri < 2; ++use_uri) {
        DWORD out = 83, policy = URLPOLICY_DISALLOW;
        CHECK(IInternetSecurityManagerEx2_ProcessUrlActionEx(
                  manager, target, URLACTION_FEATURE_ZONE_ELEVATION, (BYTE *)&policy, 4, &context, 1,
                  PUAF_NOUI, 0, &out) == E_NOTIMPL);
        CHECK(out == 83 && policy == URLPOLICY_DISALLOW);
        CHECK(IInternetSecurityManager_SetSecuritySite(base, &site) == S_OK);
        CHECK(site_refs == 2 && manager_refs == 2);
        for (scenario = 0; scenario < 6; ++scenario) {
            out = 83;
            policy = 23;
            HRESULT hr = use_uri ? IInternetSecurityManagerEx2_ProcessUrlActionEx2(
                                       manager, identity, URLACTION_FEATURE_ZONE_ELEVATION, (BYTE *)&policy,
                                       4, &context, 1, PUAF_NOUI, 0, &out)
                                 : IInternetSecurityManagerEx2_ProcessUrlActionEx(
                                       manager, target, URLACTION_FEATURE_ZONE_ELEVATION, (BYTE *)&policy, 4,
                                       &context, 1, PUAF_NOUI, 0, &out);
            CHECK(hr == expected[scenario]);
            if (FAILED(hr))
                CHECK(policy == 23 && out == 83);
            else
                CHECK(out == PUAFOUT_ISLOCKZONEPOLICY &&
                      policy == (hr == S_OK ? URLPOLICY_ALLOW : URLPOLICY_DISALLOW));
        }
        CHECK(site_refs == 1 && manager_refs == 1);
    }
    CHECK(calls == 12);
    CHECK(!IUri_Release(identity));
    CHECK(IInternetSecurityManagerEx2_Release(manager) == 1);
    CHECK(!IInternetSecurityManager_Release(base));
    CHECK(FreeLibrary(module));
    puts("PASS urlmon_actions");
    return 0;
}
