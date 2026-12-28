// Local OBJREF and pointer-moniker identity, text transfer and COM marshal path.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#define LOAD(name)                                                             \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(ole, #name); \
    CHECK(p##name)
#define OLEID(n) {n, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const GUID iid_moniker = OLEID(0xf), iid_stream = OLEID(0xc), iid_marshal = OLEID(3);
static const GUID cls_objref = OLEID(0x327), cls_pointer = OLEID(0x306);

int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(ole);
    LOAD(CoInitialize);
    LOAD(CoUninitialize);
    LOAD(CreateBindCtx);
    LOAD(CreateObjrefMoniker);
    LOAD(CreatePointerMoniker);
    LOAD(CoTaskMemFree);
    LOAD(CreateStreamOnHGlobal);
    LOAD(BindMoniker);
    LOAD(MkParseDisplayName);
    LOAD(CoMarshalInterface);
    LOAD(CoUnmarshalInterface);
    CHECK(pCoInitialize(NULL) == S_OK);
    IBindCtx *ctx = NULL;
    CHECK(pCreateBindCtx(0, &ctx) == S_OK && ctx);
    IStream *source = NULL;
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &source) == S_OK);
    IMoniker *moniker = NULL, *clone = NULL;
    CHECK(pCreateObjrefMoniker((IUnknown *)source, NULL) == E_INVALIDARG);
    CHECK(pCreateObjrefMoniker((IUnknown *)source, &moniker) == S_OK && moniker);
    DWORD system = 0;
    CHECK(IMoniker_IsSystemMoniker(moniker, &system) == S_OK && system == 8);
    DWORD hash = 0;
    CHECK(IMoniker_Hash(moniker, &hash) == S_OK && hash == (DWORD)(ULONG_PTR)source);
    LPOLESTR name = NULL;
    CHECK(IMoniker_GetDisplayName(moniker, ctx, NULL, &name) == S_OK && name);
    CHECK(!wcsncmp(name, L"OBJREF:", 7) && wcslen(name) == 99);
    CHECK(IMoniker_Release(moniker) == 0);
    ULONG eaten = 42;
    WCHAR original = name[10];
    name[10] = L'!';
    CHECK(pMkParseDisplayName(ctx, name, &eaten, &moniker) == MK_E_SYNTAX && !eaten && !moniker);
    name[10] = original;
    CHECK(pMkParseDisplayName(ctx, name, &eaten, &moniker) == S_OK && eaten == 99 && moniker);
    CHECK(FAILED(pMkParseDisplayName(ctx, name, &eaten, &clone)) && !clone && !eaten);
    pCoTaskMemFree(name);
    IStream *got = NULL;
    CHECK(pBindMoniker(moniker, 0, &iid_stream, (void **)&got) == S_OK && got == source);
    IStream_Release(got);

    for (unsigned i = 0; i < 2; ++i) {
        if (i)
            CHECK(pCreatePointerMoniker((IUnknown *)source, &moniker) == S_OK && moniker);
        IMarshal *marshal = NULL;
        CHECK(IMoniker_QueryInterface(moniker, &iid_marshal, (void **)&marshal) == S_OK);
        CLSID id;
        CHECK(IMarshal_GetUnmarshalClass(marshal, &iid_moniker, NULL, MSHCTX_INPROC, NULL, 0, &id) == S_OK);
        CHECK(!memcmp(&id, i ? &cls_pointer : &cls_objref, sizeof(id)));
        DWORD size = 0;
        CHECK(IMarshal_GetMarshalSizeMax(marshal, &iid_moniker, NULL, MSHCTX_INPROC, NULL, 0, &size) ==
                  S_OK &&
              size);
        IMarshal_Release(marshal);
        IStream *wire = NULL;
        CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &wire) == S_OK);
        CHECK(pCoMarshalInterface(wire, &iid_moniker, (IUnknown *)moniker, MSHCTX_INPROC, NULL, 0) == S_OK);
        LARGE_INTEGER zero = {0};
        CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
        CHECK(pCoUnmarshalInterface(wire, &iid_moniker, (void **)&clone) == S_OK && clone &&
              clone != moniker);
        CHECK(IMoniker_IsEqual(moniker, clone) == S_OK);
        CHECK(IMoniker_BindToStorage(clone, ctx, NULL, &iid_stream, (void **)&got) == S_OK && got == source);
        IStream_Release(got);
        CHECK(IMoniker_Release(clone) == 0);
        CHECK(IMoniker_Release(moniker) == 0);
        CHECK(IStream_Release(wire) == 0);
    }
    IBindCtx_Release(ctx);
    CHECK(IStream_Release(source) == 0);
    pCoUninitialize();
    puts("PASS ole_objref");
    return 0;
}
