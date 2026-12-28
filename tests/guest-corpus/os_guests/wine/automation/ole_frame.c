// Finite modal property frame: registered guest IPropertyPage2 posts its own close command.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <olectl.h>
#define LOAD(dll, name)                                                        \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(dll, #name); \
    CHECK(p##name)
static const IID unknown_id = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID factory_id = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID page_id = {0xb196b28d, 0xbab4, 0x101a, {0xb6, 0x9c, 0, 0xaa, 0, 0x34, 0x1d, 7}};
static const IID page2_id = {0x01e44665, 0x24ac, 0x101b, {0x84, 0xed, 8, 0, 0x2b, 0x2e, 0xc7, 0x13}};
static CLSID cls = {0x936be8ba, 0xf8ae, 0x4e93, {0x98, 0xab, 0x49, 0x87, 0x26, 0xc1, 0x34, 0x31}};
static IPropertyPageSite *site;
static IClassFactory factory;
static IPropertyPage2 page;
static __typeof__(&PostMessageW) post_message;
static __typeof__(&CoTaskMemAlloc) task_alloc;
static volatile ULONG refs = 1, factory_refs = 1, events;
static int command;
static LCID locale;
static BOOL reject;
static HRESULT WINAPI page_qi(IPropertyPage2 *this, REFIID iid, void **out) {
    if (memcmp(iid, &unknown_id, 16) && memcmp(iid, &page_id, 16) && memcmp(iid, &page2_id, 16))
        return E_NOINTERFACE;
    ++refs;
    *out = this;
    return S_OK;
}
static ULONG WINAPI page_add(IPropertyPage2 *this) {
    (void)this;
    return ++refs;
}
static ULONG WINAPI page_release(IPropertyPage2 *this) {
    (void)this;
    return --refs;
}
static HRESULT WINAPI set_site(IPropertyPage2 *this, IPropertyPageSite *s) {
    (void)this;
    if (s) {
        LCID lcid = 0;
        IUnknown *container = (IUnknown *)1;
        if (site || IPropertyPageSite_GetLocaleID(s, &lcid) != S_OK || lcid != locale)
            return E_FAIL;
        if (IPropertyPageSite_GetPageContainer(s, &container) != E_NOTIMPL || container)
            return E_FAIL;
        site = s;
        IPropertyPageSite_AddRef(s);
        events |= 1;
    } else {
        if (!site)
            return E_FAIL;
        IPropertyPageSite_Release(site);
        site = NULL;
        events |= 1024;
    }
    return S_OK;
}
static HRESULT WINAPI set_objects(IPropertyPage2 *this, ULONG count, IUnknown **objects) {
    (void)this;
    if (count == 1 && objects && *objects == (IUnknown *)&factory) {
        events |= 2;
        return reject ? E_INVALIDARG : S_OK;
    }
    if (count || objects)
        return E_FAIL;
    events |= 512;
    return S_OK;
}
static HRESULT WINAPI info(IPropertyPage2 *this, PROPPAGEINFO *p) {
    (void)this;
    if (!p || p->cb != sizeof(*p))
        return E_FAIL;
    p->size.cx = 118;
    p->size.cy = 48;
    p->pszTitle = task_alloc(sizeof(L"Guest page"));
    if (!p->pszTitle)
        return E_OUTOFMEMORY;
    memcpy(p->pszTitle, L"Guest page", sizeof(L"Guest page"));
    events |= 4;
    return S_OK;
}
static HRESULT WINAPI activate(IPropertyPage2 *this, HWND parent, LPCRECT rect, BOOL modal) {
    (void)this;
    if (!parent || !modal || !site || !rect || rect->right <= rect->left || rect->bottom <= rect->top)
        return E_FAIL;
    if (IPropertyPageSite_OnStatusChange(site, PROPPAGESTATUS_DIRTY) != S_OK)
        return E_FAIL;
    if (!post_message(parent, WM_COMMAND, (WPARAM)command, 0))
        return E_FAIL;
    events |= 8;
    return S_OK;
}
static HRESULT WINAPI deactivate(IPropertyPage2 *this) {
    (void)this;
    events |= 256;
    return S_OK;
}
static HRESULT WINAPI show(IPropertyPage2 *this, UINT cmd) {
    (void)this;
    if (cmd == SW_SHOW)
        events |= 16;
    else if (cmd == SW_HIDE)
        events |= 128;
    else
        return E_INVALIDARG;
    return S_OK;
}
static HRESULT WINAPI dirty(IPropertyPage2 *this) {
    (void)this;
    return S_OK;
}
static HRESULT WINAPI apply(IPropertyPage2 *this) {
    (void)this;
    if (!site)
        return E_FAIL;
    events |= 64;
    return IPropertyPageSite_OnStatusChange(site, PROPPAGESTATUS_CLEAN);
}
static HRESULT WINAPI edit(IPropertyPage2 *this, DISPID dispid) {
    (void)this;
    if (dispid != 113)
        return E_FAIL;
    events |= 32;
    return S_OK;
}
static HRESULT WINAPI factory_qi(IClassFactory *this, REFIID iid, void **out) {
    if (memcmp(iid, &unknown_id, 16) && memcmp(iid, &factory_id, 16))
        return E_NOINTERFACE;
    ++factory_refs;
    *out = this;
    return S_OK;
}
static ULONG WINAPI factory_add(IClassFactory *this) {
    (void)this;
    return ++factory_refs;
}
static ULONG WINAPI factory_release(IClassFactory *this) {
    (void)this;
    return --factory_refs;
}
static HRESULT WINAPI create(IClassFactory *this, IUnknown *outer, REFIID iid, void **out) {
    if (this != &factory || outer)
        return E_INVALIDARG;
    return page_qi(&page, iid, out);
}
static IClassFactoryVtbl factory_vtable = {factory_qi, factory_add, factory_release, create, NULL};
static IPropertyPage2Vtbl page_vtable = {page_qi,    page_add, page_release, set_site, activate,
                                         deactivate, info,     set_objects,  show,     NULL,
                                         dirty,      apply,    NULL,         NULL,     edit};
int main(void) {
    _Static_assert(sizeof(OCPFIPARAMS) == 72 && sizeof(PROPPAGEINFO) == 48, "Win64 property page ABI");
    HMODULE ole = LoadLibraryA("ole32.dll"), automation = LoadLibraryA("oleaut32.dll"),
            user = LoadLibraryA("user32.dll");
    CHECK(ole && automation && user);
    LOAD(ole, CoRegisterClassObject);
    LOAD(ole, CoRevokeClassObject);
    LOAD(ole, OleInitialize);
    LOAD(ole, OleUninitialize);
    LOAD(ole, CoTaskMemAlloc);
    LOAD(user, PostMessageW);
    LOAD(automation, OleCreatePropertyFrame);
    LOAD(automation, OleCreatePropertyFrameIndirect);
    CHECK((void *)pOleCreatePropertyFrameIndirect ==
          (void *)GetProcAddress(automation, MAKEINTRESOURCEA(416)));
    CHECK((void *)pOleCreatePropertyFrame == (void *)GetProcAddress(automation, MAKEINTRESOURCEA(417)));
    task_alloc = pCoTaskMemAlloc;
    post_message = pPostMessageW;
    page.lpVtbl = &page_vtable;
    factory.lpVtbl = &factory_vtable;
    CHECK(pOleInitialize(NULL) == S_OK);
    DWORD cookie = 0;
    CHECK(pCoRegisterClassObject(&cls, (IUnknown *)&factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE,
                                 &cookie) == S_OK);
    IUnknown *object = (IUnknown *)&factory;
    OCPFIPARAMS params = {sizeof(params), NULL, 0, 0, L"Guest settings", 1, &object, 1, &cls, 0x407, 113};
    locale = 0x407;
    command = IDOK;
    CHECK(pOleCreatePropertyFrameIndirect(&params) == S_OK);
    CHECK(events == 2047 && refs == 1 && !site);
    events = 0;
    locale = 0x409;
    command = IDCANCEL;
    CHECK(pOleCreatePropertyFrame(NULL, 0, 0, L"Guest settings", 1, &object, 1, &cls, locale, 0, NULL) ==
          S_OK);
    CHECK(events == (2047 - 32 - 64) && refs == 1 && !site);
    events = 0;
    reject = TRUE;
    CHECK(pOleCreatePropertyFrame(NULL, 0, 0, NULL, 1, &object, 1, &cls, locale, 0, NULL) == E_INVALIDARG);
    CHECK(events == (1 + 2 + 1024) && refs == 1 && !site);
    CHECK(pCoRevokeClassObject(cookie) == S_OK && factory_refs == 1);
    pOleUninitialize();
    puts("PASS ole_frame");
    return 0;
}
