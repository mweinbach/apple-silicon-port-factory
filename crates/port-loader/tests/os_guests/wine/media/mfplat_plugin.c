#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfapi.h>
#include <mftransform.h>

#define BIND(mod, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(mod, #name); \
    CHECK(p##name)
static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID transform_iid = {0xbf94c121, 0x5b05, 0x4e6f, {0x80, 0, 0xba, 0x59, 0x89, 0x61, 0x41, 0x4d}};
static const GUID factory_iid = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID id_key = {0x6821c42b, 0x65a4, 0x4e82, {0x99, 0xbc, 0x9a, 0x88, 0x20, 0x5e, 0xcd, 0x0c}};
static const GUID local_key = {0x543186e4, 0x4649, 0x4e65, {0xb5, 0x88, 0x4a, 0xa3, 0x52, 0xaf, 0xf3, 0x79}};
static volatile LONG transform_refs, factory_refs = 1, creates;

/* Only COM identity and lifetime are under test. */
static ULONG WINAPI transform_addref(IMFTransform *self) {
    (void)self;
    return InterlockedIncrement(&transform_refs);
}
static ULONG WINAPI transform_release(IMFTransform *self) {
    (void)self;
    return InterlockedDecrement(&transform_refs);
}
static HRESULT WINAPI transform_qi(IMFTransform *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &unknown_iid, 16) && memcmp(iid, &transform_iid, 16))
        return E_NOINTERFACE;
    *out = self;
    transform_addref(self);
    return S_OK;
}
static IMFTransformVtbl transform_vt = {
    .QueryInterface = transform_qi, .AddRef = transform_addref, .Release = transform_release};
static IMFTransform transform = {&transform_vt};
static ULONG WINAPI factory_addref(IClassFactory *self) {
    (void)self;
    return InterlockedIncrement(&factory_refs);
}
static ULONG WINAPI factory_release(IClassFactory *self) {
    (void)self;
    return InterlockedDecrement(&factory_refs);
}
static HRESULT WINAPI factory_qi(IClassFactory *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &unknown_iid, 16) && memcmp(iid, &factory_iid, 16))
        return E_NOINTERFACE;
    *out = self;
    factory_addref(self);
    return S_OK;
}
static HRESULT WINAPI factory_create(IClassFactory *self, IUnknown *outer, REFIID iid, void **out) {
    (void)self;
    if (outer)
        return CLASS_E_NOAGGREGATION;
    if (memcmp(iid, &transform_iid, 16))
        return E_NOINTERFACE;
    InterlockedIncrement(&creates);
    return transform_qi(&transform, iid, out);
}
static IClassFactoryVtbl factory_vt = {.QueryInterface = factory_qi,
                                       .AddRef = factory_addref,
                                       .Release = factory_release,
                                       .CreateInstance = factory_create};
static IClassFactory factory = {&factory_vt};

int main(void) {
    HMODULE mf = LoadLibraryW(L"mfplat.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(mf && ole);
    BIND(mf, MFGetPluginControl);
    BIND(mf, MFTRegister);
    BIND(mf, MFTUnregister);
    BIND(mf, MFTRegisterLocal);
    BIND(mf, MFTUnregisterLocal);
    BIND(mf, MFTEnumEx);
    BIND(ole, CoTaskMemFree);
    GUID cat = {0xfb633c4a, 0xbe96, 0x44ed, {0xba, 0x1a, 0x5f, 0xed, 0xc8, 0x80, 0x50, 0xb3}};
    GUID first = {0x19121799, 0x165e, 0x4e69, {0x96, 0x3c, 0x3f, 0x1b, 0x9f, 0x44, 0x15, 0x4c}};
    GUID second = first;
    second.Data1++;
    MFT_REGISTER_TYPE_INFO type = {cat, first};
    LPCWSTR selector = L"{19121799-165E-4E69-963C-3F1B9F44154C}";
    CHECK(pMFTRegister(first, cat, L"first", 1, 1, &type, 0, NULL, NULL) == S_OK);
    CHECK(pMFTRegister(second, cat, L"second", 1, 1, &type, 0, NULL, NULL) == S_OK);
    CHECK(pMFTRegisterLocal(&factory, &cat, L"local", 1, 1, &type, 0, NULL) == S_OK);
    CHECK(factory_refs == 2);
    IMFPluginControl *control = NULL;
    CHECK(pMFGetPluginControl(&control) == S_OK && control);
    CHECK(IMFPluginControl_SetPreferredClsid(control, 0, selector, &second) == S_OK);
    GUID got;
    WCHAR *readback = NULL;
    CHECK(IMFPluginControl_GetPreferredClsidByIndex(control, 0, 0, &readback, &got) == S_OK);
    CHECK(readback && !wcscmp(selector, readback) && !memcmp(&got, &second, 16));
    pCoTaskMemFree(readback);
    IMFActivate **list = NULL;
    UINT32 count = 0, value = 0;
    CHECK(pMFTEnumEx(cat, 0, &type, NULL, &list, &count) == S_OK && count == 3 && list);
    CHECK(IMFActivate_GetUINT32(list[0], &local_key, &value) == S_OK && value == 1);
    CHECK(IMFActivate_GetGUID(list[1], &id_key, &got) == S_OK && !memcmp(&got, &second, 16));
    CHECK(IMFActivate_GetGUID(list[2], &id_key, &got) == S_OK && !memcmp(&got, &first, 16));
    CHECK(pMFTUnregisterLocal(&factory) == S_OK && factory_refs == 2);
    CHECK(pMFTUnregisterLocal(&factory) == HRESULT_FROM_WIN32(ERROR_NOT_FOUND));
    IUnknown *a = NULL, *b = NULL;
    CHECK(IMFActivate_ActivateObject(list[0], &unknown_iid, (void **)&a) == S_OK && a);
    CHECK(IMFActivate_ActivateObject(list[0], &unknown_iid, (void **)&b) == S_OK && b == a);
    CHECK(creates == 1 && transform_refs == 3);
    IUnknown_Release(a);
    IUnknown_Release(b);
    CHECK(IMFActivate_DetachObject(list[0]) == S_OK && transform_refs == 0);
    CHECK(IMFActivate_ActivateObject(list[0], &unknown_iid, (void **)&a) == S_OK && a);
    CHECK(creates == 2 && transform_refs == 2);
    IUnknown_Release(a);
    CHECK(IMFActivate_ShutdownObject(list[0]) == S_OK && transform_refs == 0);
    for (UINT32 i = 0; i < count; ++i)
        IMFActivate_Release(list[i]);
    pCoTaskMemFree(list);
    CHECK(factory_refs == 1);
    CHECK(IMFPluginControl_SetDisabled(control, 0, &second, TRUE) == S_OK);
    CHECK(pMFTEnumEx(cat, 0, &type, NULL, &list, &count) == S_OK && count == 1 && list);
    CHECK(IMFActivate_GetGUID(list[0], &id_key, &got) == S_OK && !memcmp(&got, &first, 16));
    IMFActivate_Release(list[0]);
    pCoTaskMemFree(list);
    CHECK(IMFPluginControl_SetDisabled(control, 0, &second, FALSE) == S_OK);
    CHECK(IMFPluginControl_SetPreferredClsid(control, 0, selector, NULL) == S_OK);
    IMFPluginControl_Release(control);
    CHECK(pMFTUnregister(first) == S_OK && pMFTUnregister(second) == S_OK);
    puts("mfplat plugin filtering and guest IClassFactory activation OK");
    puts("PASS mfplat_plugin");
    return 0;
}
