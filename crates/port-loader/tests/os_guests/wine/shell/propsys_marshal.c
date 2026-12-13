// In-process aggregate identity, two separate IMarshal/CoMarshal streams,
// single-use packet rejection, and a retained local GIT registration.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <propsys.h>
#define LOAD(dll, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(dll, #sym); \
    CHECK(p##sym)
#define OLEID(n) {n, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const IID iid_store = {0x886d8eeb, 0x8cf2, 0x4446, {0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99}};
static const IID iid_unknown = OLEID(0), iid_marshal = OLEID(3);
static const IID cls_table = OLEID(0x323), iid_table = OLEID(0x146);
static const PROPERTYKEY key = {
    {0xb725f130, 0x47ef, 0x101a, {0xa5, 0xf1, 0x02, 0x60, 0x8c, 0x9e, 0xeb, 0xac}}, 42};

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll"), ps = LoadLibraryW(L"propsys.dll");
    CHECK(ole && ps);
    LOAD(ole, CoInitializeEx);
    LOAD(ole, CoUninitialize);
    LOAD(ole, CoCreateInstance);
    LOAD(ole, CreateStreamOnHGlobal);
    LOAD(ole, CoMarshalInterface);
    LOAD(ole, CoUnmarshalInterface);
    LOAD(ps, PSCreateMemoryPropertyStore);
    CHECK(SUCCEEDED(pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED)));
    IPropertyStore *store = NULL;
    CHECK(pPSCreateMemoryPropertyStore(&iid_store, (void **)&store) == S_OK && store);
    PROPVARIANT pv = {0};
    pv.vt = VT_UI4;
    pv.ulVal = 17;
    CHECK(IPropertyStore_SetValue(store, &key, &pv) == S_OK);

    IMarshal *marshal = NULL;
    IUnknown *identity = NULL;
    CHECK(IPropertyStore_QueryInterface(store, &iid_marshal, (void **)&marshal) == S_OK && marshal);
    CHECK(IMarshal_QueryInterface(marshal, &iid_unknown, (void **)&identity) == S_OK);
    CHECK(identity == (IUnknown *)store);
    IUnknown_Release(identity);

    IStream *direct = NULL, *framed = NULL;
    LARGE_INTEGER zero = {0};
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &direct) == S_OK && direct);
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &framed) == S_OK && framed);
    CHECK(IMarshal_MarshalInterface(marshal, direct, &iid_store, store, MSHCTX_INPROC, NULL,
                                    MSHLFLAGS_TABLESTRONG | MSHLFLAGS_TABLEWEAK) == E_INVALIDARG);
    CHECK(IMarshal_MarshalInterface(marshal, direct, &iid_store, store, MSHCTX_INPROC, NULL, 0) == S_OK);
    CHECK(pCoMarshalInterface(framed, &iid_store, (IUnknown *)store, MSHCTX_INPROC, NULL, 0) == S_OK);
    pv.ulVal = 491;
    CHECK(IPropertyStore_SetValue(store, &key, &pv) == S_OK);
    IGlobalInterfaceTable *table = NULL;
    DWORD cookie = 0;
    CHECK(pCoCreateInstance(&cls_table, NULL, CLSCTX_INPROC_SERVER, &iid_table, (void **)&table) == S_OK &&
          table);
    CHECK(IGlobalInterfaceTable_RegisterInterfaceInGlobal(table, (IUnknown *)store, &iid_store, &cookie) ==
              S_OK &&
          cookie);
    IPropertyStore_Release(store);
    IPropertyStore *item = NULL;
    CHECK(IStream_Seek(direct, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IMarshal_UnmarshalInterface(marshal, direct, &iid_store, (void **)&item) == S_OK && item == store);
    pv.ulVal = 0;
    CHECK(IPropertyStore_GetValue(item, &key, &pv) == S_OK && pv.vt == VT_UI4 && pv.ulVal == 491);
    IPropertyStore_Release(item);
    CHECK(IStream_Seek(direct, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(FAILED(IMarshal_UnmarshalInterface(marshal, direct, &iid_store, (void **)&item)) && !item);
    IStream_Release(direct);
    IMarshal_Release(marshal);

    CHECK(IStream_Seek(framed, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pCoUnmarshalInterface(framed, &iid_store, (void **)&item) == S_OK && item == store);
    pv.ulVal = 773;
    CHECK(IPropertyStore_SetValue(item, &key, &pv) == S_OK);
    IPropertyStore_Release(item);
    CHECK(IStream_Seek(framed, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(FAILED(pCoUnmarshalInterface(framed, &iid_store, (void **)&item)) && !item);
    IStream_Release(framed);

    CHECK(IGlobalInterfaceTable_GetInterfaceFromGlobal(table, cookie, &iid_store, (void **)&item) == S_OK &&
          item);
    pv.ulVal = 0;
    CHECK(IPropertyStore_GetValue(item, &key, &pv) == S_OK && pv.vt == VT_UI4 && pv.ulVal == 773);
    CHECK(IGlobalInterfaceTable_RevokeInterfaceFromGlobal(table, cookie) == S_OK);
    CHECK(IPropertyStore_Release(item) == 0);
    CHECK(FAILED(IGlobalInterfaceTable_GetInterfaceFromGlobal(table, cookie, &iid_store, (void **)&item)) &&
          !item);
    IGlobalInterfaceTable_Release(table);
    pCoUninitialize();
    CHECK(FreeLibrary(ps) && FreeLibrary(ole));
    puts("propsys marshal guest OK");
    puts("PASS propsys_marshal");
    return 0;
}
