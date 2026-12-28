// Local IClassFactory, IOleObject and scalar Automation references.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define COBJMACROS
#include "check.h"
#include <ole2.h>
#include <oleauto.h>

#define LOAD(module, name)                                             \
    __typeof__(&name) p##name = (void *)GetProcAddress(module, #name); \
    CHECK(p##name)
#define OLEID(n) {n, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const GUID cls = {0x2e5d0389, 0x4dca, 0x4af8, {0xb8, 0xe9, 0x79, 0x19, 0x6a, 0x4e, 0x2b, 0x79}};
static const GUID object_id = OLEID(0x112), factory_id = OLEID(1), unknown_id = OLEID(0);
static __typeof__(&OleCreateDefaultHandler) handler;
static unsigned refs = 1, created, unexpected_queries;

static HRESULT WINAPI malformed_qi(IUnknown *self, REFIID iid, void **out) {
    (void)self;
    (void)iid;
    ++unexpected_queries;
    *out = NULL;
    return E_NOINTERFACE;
}
static HRESULT WINAPI query(IClassFactory *self, REFIID iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &unknown_id, 16) && memcmp(iid, &factory_id, 16))
        return E_NOINTERFACE;
    *out = self;
    ++refs;
    return S_OK;
}
static ULONG WINAPI add(IClassFactory *self) {
    (void)self;
    return ++refs;
}
static ULONG WINAPI release(IClassFactory *self) {
    (void)self;
    return --refs;
}
static HRESULT WINAPI create(IClassFactory *self, IUnknown *outer, REFIID iid, void **out) {
    (void)self;
    ++created;
    if (created == 1) {
        // An interface without Release cannot safely become an owned result.
        static IUnknownVtbl bad_table = {malformed_qi, NULL, NULL};
        static IUnknown bad = {&bad_table};
        *out = &bad;
        return S_OK;
    }
    return handler(&cls, outer, iid, out);
}

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll"), aut = LoadLibraryW(L"oleaut32.dll");
    CHECK(ole && aut);
    LOAD(ole, OleCreateDefaultHandler);
    LOAD(ole, OleCreateEmbeddingHelper);
    LOAD(aut, VarFormat);
    LOAD(aut, VarFormatNumber);
    LOAD(aut, SysAllocStringLen);
    LOAD(aut, SysStringLen);
    LOAD(aut, SysFreeString);
    handler = pOleCreateDefaultHandler;

    IClassFactoryVtbl table = {query, add, release, create, NULL};
    IClassFactory factory = {&table};
    IOleObject *obj = (IOleObject *)(uintptr_t)1;
    CHECK(pOleCreateEmbeddingHelper(&cls, NULL, EMBDHLP_INPROC_SERVER, &factory, &object_id, (void **)&obj) ==
          E_NOTIMPL);
    CHECK(!obj && refs == 1 && created == 1 && !unexpected_queries);
    CHECK(pOleCreateEmbeddingHelper(&cls, NULL, EMBDHLP_INPROC_SERVER, &factory, &object_id, (void **)&obj) ==
          S_OK);
    CHECK(obj && refs == 2 && created == 2 && !unexpected_queries);
    CHECK(IOleObject_SetHostNames(obj, L"Host", L"Item") == S_OK);
    GUID got = {0};
    CHECK(IOleObject_GetUserClassID(obj, &got) == S_OK && !memcmp(&got, &cls, sizeof got));
    CHECK(IOleObject_Release(obj) == 0 && refs == 1);

    VARIANT v, inner;
    memset(&v, 0, sizeof(v));
    memset(&inner, 0, sizeof(inner));
    V_VT(&v) = VT_VARIANT | VT_BYREF;
    V_VARIANTREF(&v) = &inner;
    V_VT(&inner) = VT_BSTR | VT_BYREF;
    BSTR original = pSysAllocStringLen(L"A\0B", 3), value = NULL;
    CHECK(original);
    V_BSTRREF(&inner) = &original;
    CHECK(pVarFormat(&v, NULL, 0, 0, 0, &value) == S_OK);
    CHECK(value && original != value && pSysStringLen(value) == 3);
    CHECK(!memcmp(value, original, 6));
    pSysFreeString(original);
    pSysFreeString(value);

    V_VT(&inner) = VT_VARIANT | VT_BYREF;
    V_VARIANTREF(&inner) = &v;
    CHECK(pVarFormat(&v, NULL, 0, 0, 0, &value) == E_INVALIDARG && !value);
    V_VT(&inner) = VT_I4 | VT_BYREF;
    LONG number = -42;
    BYTE unaligned[sizeof(LONG) + 1];
    memcpy(unaligned + 1, &number, sizeof number);
    V_I4REF(&inner) = (LONG *)(unaligned + 1);
    CHECK(pVarFormatNumber(&v, 0, -1, 0, 0, 0, &value) == S_OK);
    CHECK(value && pSysStringLen(value) == 3 && !wcscmp(value, L"-42"));
    pSysFreeString(value);
    puts("PASS ole_callbacks");
    return 0;
}
