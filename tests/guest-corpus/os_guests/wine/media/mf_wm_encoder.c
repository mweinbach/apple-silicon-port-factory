#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <mfapi.h>
#include <mfidl.h>
#include <mftransform.h>
#include <mferror.h>
#include <propsys.h>

typedef HRESULT(WINAPI *CreateType)(IMFMediaType **);
typedef HRESULT(WINAPI *CreateStore)(REFIID, void **);
typedef HRESULT(WINAPI *CreateActivation)(IMFMediaType *, IPropertyStore *, IMFActivate **);
typedef HRESULT(WINAPI *Register)(IClassFactory *, REFGUID, LPCWSTR, UINT32, UINT32,
                                  const MFT_REGISTER_TYPE_INFO *, UINT32, const MFT_REGISTER_TYPE_INFO *);
typedef HRESULT(WINAPI *Unregister)(IClassFactory *);

#define MT_BASE(n) {n, 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}}
static const GUID unknown_iid = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID factory_iid = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID mft_iid = {0xbf94c121, 0x5b05, 0x4e6f, {0x80, 0, 0xba, 0x59, 0x89, 0x61, 0x41, 0x4d}};
static const GUID store_iid = {0x886d8eeb, 0x8cf2, 0x4446, {0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99}};
static const GUID cats[] = {
    {0x91c64bd0, 0xf91e, 0x4d8c, {0x92, 0x76, 0xdb, 0x24, 0x82, 0x79, 0xd9, 0x75}},
    {0xf79eac7d, 0xe545, 0x4387, {0xbd, 0xee, 0xd6, 0x47, 0xd7, 0xbd, 0xe4, 0x2a}},
};
static const GUID major_key = {0x48eba18e, 0xf8c9, 0x4687, {0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f}};
static const GUID subtype_key = {
    0xf7e34c9a, 0x42e8, 0x4714, {0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5}};
static const GUID major[] = {MT_BASE(0x73647561), MT_BASE(0x73646976)};
static const GUID raw[] = {MT_BASE(1), MT_BASE(0x3231564e)};
static const GUID encoded[] = {MT_BASE(0x162), MT_BASE(0x33564d57)};
static const PROPERTYKEY option = {{0x26429, 0, 0, {0}}, 2};

/* The in-process test MFT verifies configuration order and its copied
 * property store. There is no encoder or hardware access in this probe. */
static IPropertyStore *settings;
static IMFMediaType *available, *input, *output;
static ULONG mft_refs = 1, factory_refs = 1;
static int video;
static ULONG WINAPI mft_add(IMFTransform *self) {
    (void)self;
    return ++mft_refs;
}
static ULONG WINAPI mft_release(IMFTransform *self) {
    (void)self;
    return --mft_refs;
}
static HRESULT WINAPI mft_query(IMFTransform *self, REFIID iid, void **out) {
    *out = NULL;
    if (!memcmp(iid, &store_iid, sizeof(GUID)))
        return IPropertyStore_QueryInterface(settings, iid, out);
    if (memcmp(iid, &unknown_iid, sizeof(GUID)) && memcmp(iid, &mft_iid, sizeof(GUID)))
        return E_NOINTERFACE;
    mft_add(self);
    *out = self;
    return S_OK;
}
static HRESULT WINAPI mft_count(IMFTransform *self, DWORD *in, DWORD *out) {
    (void)self;
    *in = *out = 1;
    return S_OK;
}
static HRESULT WINAPI mft_ids(IMFTransform *self, DWORD n, DWORD *in, DWORD m, DWORD *out) {
    (void)self;
    if (n != 1 || !in || m != 1 || !out)
        return E_INVALIDARG;
    *in = *out = 0;
    return S_OK;
}
static HRESULT WINAPI mft_offer(IMFTransform *self, DWORD id, DWORD index, IMFMediaType **out) {
    (void)self;
    if (id || index)
        return MF_E_NO_MORE_TYPES;
    IMFMediaType_AddRef(available);
    *out = available;
    return S_OK;
}
static HRESULT WINAPI mft_get_in(IMFTransform *self, DWORD id, IMFMediaType **out) {
    (void)self;
    *out = NULL;
    if (id || !input)
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    IMFMediaType_AddRef(input);
    *out = input;
    return S_OK;
}
static HRESULT WINAPI mft_get_out(IMFTransform *self, DWORD id, IMFMediaType **out) {
    (void)self;
    *out = NULL;
    if (id || !output)
        return MF_E_TRANSFORM_TYPE_NOT_SET;
    IMFMediaType_AddRef(output);
    *out = output;
    return S_OK;
}
static HRESULT WINAPI mft_set_in(IMFTransform *self, DWORD id, IMFMediaType *type, DWORD flags) {
    (void)self;
    if (id || flags || input || !type || (!video && !output))
        return MF_E_INVALIDREQUEST;
    IMFMediaType_AddRef(type);
    input = type;
    return S_OK;
}
static HRESULT WINAPI mft_set_out(IMFTransform *self, DWORD id, IMFMediaType *type, DWORD flags) {
    (void)self;
    if (id || flags || output || !type || (video && !input))
        return MF_E_INVALIDREQUEST;
    PROPVARIANT prop = {0};
    if (IPropertyStore_GetValue(settings, &option, &prop) != S_OK || prop.vt != VT_UI4 || prop.ulVal != 73)
        return E_INVALIDARG;
    IMFMediaType_AddRef(type);
    output = type;
    return S_OK;
}
static HRESULT WINAPI mft_process(IMFTransform *self, DWORD flags, DWORD count, MFT_OUTPUT_DATA_BUFFER *data,
                                  DWORD *status) {
    (void)self;
    if (flags || count != 1 || !data || !status || data->dwStatus != 0xabcd)
        return E_INVALIDARG;
    *status = 0;
    return MF_E_TRANSFORM_NEED_MORE_INPUT;
}
static IMFTransformVtbl mft_vtable = {
    .QueryInterface = mft_query,
    .AddRef = mft_add,
    .Release = mft_release,
    .GetStreamCount = mft_count,
    .GetStreamIDs = mft_ids,
    .GetInputAvailableType = mft_offer,
    .SetInputType = mft_set_in,
    .SetOutputType = mft_set_out,
    .GetInputCurrentType = mft_get_in,
    .GetOutputCurrentType = mft_get_out,
    .ProcessOutput = mft_process,
};
static IMFTransform encoder = {&mft_vtable};
static ULONG WINAPI class_add(IClassFactory *self) {
    (void)self;
    return ++factory_refs;
}
static ULONG WINAPI class_release(IClassFactory *self) {
    (void)self;
    return --factory_refs;
}
static HRESULT WINAPI class_query(IClassFactory *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &unknown_iid, sizeof(GUID)) && memcmp(iid, &factory_iid, sizeof(GUID)))
        return E_NOINTERFACE;
    class_add(self);
    *out = self;
    return S_OK;
}
static HRESULT WINAPI make_encoder(IClassFactory *self, IUnknown *outer, REFIID iid, void **out) {
    (void)self;
    return outer ? CLASS_E_NOAGGREGATION : mft_query(&encoder, iid, out);
}
static IClassFactoryVtbl factory_vtable = {
    .QueryInterface = class_query,
    .AddRef = class_add,
    .Release = class_release,
    .CreateInstance = make_encoder,
};
static IClassFactory factory = {&factory_vtable};

int main(void) {
    HMODULE mf = LoadLibraryA("mf.dll"), plat = LoadLibraryA("mfplat.dll"), ps = LoadLibraryA("propsys.dll");
    CHECK(mf && plat && ps);
    CreateType create_type = (CreateType)GetProcAddress(plat, "MFCreateMediaType");
    CreateStore create_store = (CreateStore)GetProcAddress(ps, "PSCreateMemoryPropertyStore");
    Register reg = (Register)GetProcAddress(plat, "MFTRegisterLocal");
    Unregister unreg = (Unregister)GetProcAddress(plat, "MFTUnregisterLocal");
    CreateActivation create[] = {
        (CreateActivation)GetProcAddress(mf, "MFCreateWMAEncoderActivate"),
        (CreateActivation)GetProcAddress(mf, "MFCreateWMVEncoderActivate"),
    };
    CHECK(create_type && create_store && reg && unreg && create[0] && create[1]);
    for (video = 0; video < 2; video++) {
        IMFMediaType *target = NULL;
        IPropertyStore *store = NULL;
        CHECK(create_type(&target) == S_OK && create_type(&available) == S_OK);
        CHECK(IMFMediaType_SetGUID(target, &major_key, &major[video]) == S_OK);
        CHECK(IMFMediaType_SetGUID(target, &subtype_key, &encoded[video]) == S_OK);
        CHECK(IMFMediaType_SetGUID(available, &major_key, &major[video]) == S_OK);
        CHECK(IMFMediaType_SetGUID(available, &subtype_key, &raw[video]) == S_OK);
        CHECK(create_store(&store_iid, (void **)&store) == S_OK);
        CHECK(create_store(&store_iid, (void **)&settings) == S_OK);
        PROPVARIANT prop = {0};
        prop.vt = VT_UI4;
        prop.ulVal = 73;
        CHECK(IPropertyStore_SetValue(store, &option, &prop) == S_OK);
        IMFActivate *act = (IMFActivate *)(uintptr_t)1;
        CHECK(create[!video](target, store, &act) == MF_E_INVALIDMEDIATYPE && !act);
        CHECK(create[video](target, store, &act) == S_OK && act);
        prop.ulVal = 45;
        CHECK(IPropertyStore_SetValue(store, &option, &prop) == S_OK);
        IPropertyStore_Release(store);
        CHECK(IMFMediaType_SetGUID(target, &subtype_key, &raw[video]) == S_OK);
        IMFMediaType_Release(target);

        IMFTransform *mft = NULL;
        CHECK(IMFActivate_ActivateObject(act, &mft_iid, (void **)&mft) == (HRESULT)0xc00da412 && !mft);
        MFT_REGISTER_TYPE_INFO filter = {major[video], encoded[video]};
        CHECK(reg(&factory, &cats[video], L"Local WM test", 1, 0, NULL, 1, &filter) == S_OK);
        CHECK(IMFActivate_ActivateObject(act, &mft_iid, (void **)&mft) == S_OK && mft);
        CHECK(unreg(&factory) == S_OK && factory_refs == 1);
        IMFMediaType *received = NULL;
        GUID actual;
        CHECK(IMFTransform_GetOutputCurrentType(mft, 0, &received) == S_OK);
        CHECK(IMFMediaType_GetGUID(received, &subtype_key, &actual) == S_OK);
        CHECK(!memcmp(&actual, &encoded[video], sizeof(actual)));
        CHECK(IMFTransform_SetOutputType(mft, 0, received, 1) == S_OK);
        CHECK(IMFTransform_SetOutputType(mft, 0, available, 0) == MF_E_INVALIDMEDIATYPE);
        IMFMediaType_Release(received);
        IPropertyStore *frozen = NULL;
        CHECK(IMFTransform_QueryInterface(mft, &store_iid, (void **)&frozen) == S_OK);
        CHECK(IPropertyStore_SetValue(frozen, &option, &prop) == STG_E_ACCESSDENIED);
        CHECK(IPropertyStore_GetValue(frozen, &option, &prop) == S_OK && prop.ulVal == 73);
        IPropertyStore_Release(frozen);
        DWORD status = 123;
        MFT_OUTPUT_DATA_BUFFER data = {0};
        data.dwStatus = 0xabcd;
        CHECK(IMFTransform_ProcessOutput(mft, 0, 1, &data, &status) == MF_E_TRANSFORM_NEED_MORE_INPUT &&
              !status);
        CHECK(IMFActivate_ShutdownObject(act) == S_OK);
        CHECK(IMFTransform_GetOutputCurrentType(mft, 0, &received) == MF_E_SHUTDOWN && !received);
        IMFTransform_Release(mft);
        IMFActivate_Release(act);
        CHECK(mft_refs == 1 && input && output);
        IMFMediaType_Release(input);
        IMFMediaType_Release(output);
        IMFMediaType_Release(available);
        IPropertyStore_Release(settings);
        input = output = available = NULL;
    }
    puts("PASS mf_wm_encoder");
    return 0;
}
