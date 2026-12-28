// Exercise Ole32DllGetClassObject, the manual reset event and the global table.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#define LOAD(dll, name)                                                        \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(dll, #name); \
    CHECK(p##name)
#define OLEID(n) {n, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const GUID event_cls = OLEID(0x32c), table_cls = OLEID(0x323);
static const GUID sync_iid = OLEID(0x30), handle_iid = OLEID(0x31), table_iid = OLEID(0x146);
static const GUID factory_iid = OLEID(1), unknown_iid = OLEID(0);
typedef HRESULT(WINAPI *Server)(REFCLSID, REFIID, void **);

int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(ole);
    LOAD(ole, CoInitializeEx);
    LOAD(ole, CoUninitialize);
    LOAD(ole, CoCreateInstance);
    LOAD(ole, CoGetClassObject);
    Server server = (Server)GetProcAddress(ole, "Ole32DllGetClassObject");
    CHECK(server);
    CHECK(pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);
    IClassFactory *cf = (IClassFactory *)1;
    CHECK(server(&unknown_iid, &factory_iid, (void **)&cf) == CLASS_E_CLASSNOTAVAILABLE && !cf);
    CHECK(server(&event_cls, &sync_iid, (void **)&cf) == E_NOINTERFACE && !cf);
    CHECK(server(&event_cls, &factory_iid, (void **)&cf) == S_OK && cf);
    ISynchronize *sync = NULL;
    CHECK(IClassFactory_CreateInstance(cf, (IUnknown *)cf, &sync_iid, (void **)&sync) ==
              CLASS_E_NOAGGREGATION &&
          !sync);
    CHECK(IClassFactory_CreateInstance(cf, NULL, &sync_iid, (void **)&sync) == S_OK && sync);
    CHECK(IClassFactory_Release(cf) == 0);
    ISynchronizeHandle *view = NULL;
    CHECK(ISynchronize_QueryInterface(sync, &handle_iid, (void **)&view) == S_OK && view);
    IUnknown *identity = NULL;
    CHECK(ISynchronizeHandle_QueryInterface(view, &unknown_iid, (void **)&identity) == S_OK &&
          identity == (IUnknown *)sync);
    CHECK(IUnknown_Release(identity) == 2);
    BYTE slot[10] = {0xa1, 0, 0, 0, 0, 0, 0, 0, 0, 0xb2};
    CHECK(ISynchronizeHandle_GetHandle(view, (HANDLE *)(slot + 1)) == S_OK);
    HANDLE event;
    memcpy(&event, slot + 1, sizeof(event));
    CHECK(event && slot[0] == 0xa1 && slot[9] == 0xb2);
    CHECK(ISynchronize_Wait(sync, 0, 0) == RPC_S_CALLPENDING);
    CHECK(ISynchronize_Signal(sync) == S_OK);
    CHECK(ISynchronize_Wait(sync, 0, 0) == S_OK && WaitForSingleObject(event, 0) == WAIT_OBJECT_0);
    CHECK(ISynchronize_Reset(sync) == S_OK && WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(SetEvent(event) && ISynchronize_Wait(sync, 0, 0) == S_OK);
    CHECK(ISynchronizeHandle_Release(view) == 1);

    CHECK(pCoGetClassObject(&table_cls, CLSCTX_INPROC_SERVER, NULL, &factory_iid, (void **)&cf) == S_OK);
    IGlobalInterfaceTable *table = NULL, *same = NULL;
    CHECK(IClassFactory_CreateInstance(cf, NULL, &table_iid, (void **)&table) == S_OK && table);
    CHECK(IClassFactory_Release(cf) == 0);
    CHECK(pCoCreateInstance(&table_cls, NULL, CLSCTX_INPROC_SERVER, &table_iid, (void **)&same) == S_OK &&
          same == table);
    CHECK(IGlobalInterfaceTable_Release(same) == 1);
    DWORD cookie = 0;
    CHECK(IGlobalInterfaceTable_RegisterInterfaceInGlobal(table, (IUnknown *)sync, &sync_iid, &cookie) ==
              S_OK &&
          cookie);
    CHECK(ISynchronize_Release(sync) == 1);
    void *got = (void *)1;
    CHECK(IGlobalInterfaceTable_GetInterfaceFromGlobal(table, cookie, &factory_iid, &got) == E_NOINTERFACE &&
          !got);
    for (unsigned i = 0; i < 2; ++i) {
        CHECK(IGlobalInterfaceTable_GetInterfaceFromGlobal(table, cookie, &sync_iid, &got) == S_OK &&
              got == sync);
        CHECK(ISynchronize_Wait((ISynchronize *)got, 0, 0) == S_OK);
        CHECK(ISynchronize_Release((ISynchronize *)got) == 1);
    }
    CHECK(IGlobalInterfaceTable_RevokeInterfaceFromGlobal(table, cookie) == S_OK);
    CHECK(IGlobalInterfaceTable_GetInterfaceFromGlobal(table, cookie, &sync_iid, &got) == E_INVALIDARG &&
          !got);
    CHECK(IGlobalInterfaceTable_RevokeInterfaceFromGlobal(table, cookie) == E_INVALIDARG);
    CHECK(IGlobalInterfaceTable_Release(table) == 1);
    pCoUninitialize();
    puts("PASS ole_builtin");
    return 0;
}
