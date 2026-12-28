// Automatic free-threaded OBJREF, retained tear-off interface, and repeated
// cross-apartment IGlobalInterfaceTable reads of the same private stream.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>

#define LOAD(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(ole, #name); \
    CHECK(p##name)
#define OLEID(n) {n, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const IID unknown = OLEID(0), marshal = OLEID(3), cls_ftm = OLEID(0x33a);
static const IID cls_global = OLEID(0x323), iid_global = OLEID(0x146);
static const IID requested = {0x65ce3391, 0x913a, 0x465e, {0x81, 0x1a, 0xba, 0x28, 0xc7, 0x44, 0xb0, 0x63}};
static IUnknown primary, secondary, *inner;
static volatile LONG refs = 1, tearoffs;
static volatile DWORD query_thread;
static ULONG WINAPI add_ref(IUnknown *self) {
    return InterlockedIncrement(self == &primary ? &refs : &tearoffs);
}
static ULONG WINAPI release(IUnknown *self) {
    return InterlockedDecrement(self == &primary ? &refs : &tearoffs);
}
static HRESULT WINAPI query(IUnknown *self, REFIID iid, void **out) {
    (void)self;
    query_thread = GetCurrentThreadId();
    if (!memcmp(iid, &marshal, sizeof(IID)))
        return IUnknown_QueryInterface(inner, iid, out);
    if (!memcmp(iid, &unknown, sizeof(IID)))
        *out = &primary;
    else if (!memcmp(iid, &requested, sizeof(IID)))
        *out = &secondary;
    else {
        *out = NULL;
        return E_NOINTERFACE;
    }
    add_ref(*out);
    return S_OK;
}
static IUnknownVtbl vt = {query, add_ref, release};
static IUnknown primary = {&vt}, secondary = {&vt};
static IGlobalInterfaceTable *table;
static DWORD cookie;
static DWORD WINAPI receive(void *arg) {
    HMODULE ole = arg;
    LOAD(CoInitializeEx);
    LOAD(CoUninitialize);
    CHECK(pCoInitializeEx(NULL, COINIT_MULTITHREADED) == S_OK);
    for (int i = 0; i < 4; i++) {
        IUnknown *out = NULL;
        const IID *iid = i % 2 ? &unknown : &requested;
        CHECK(IGlobalInterfaceTable_GetInterfaceFromGlobal(table, cookie, iid, (void **)&out) == S_OK);
        CHECK(query_thread == GetCurrentThreadId());
        CHECK(out == (i % 2 ? &primary : &secondary));
        CHECK(IUnknown_Release(out) == 1);
        CHECK(refs == 1 && tearoffs == 1);
    }
    CHECK(IGlobalInterfaceTable_RevokeInterfaceFromGlobal(table, cookie) == S_OK);
    CHECK(refs == 1 && !tearoffs);
    pCoUninitialize();
    return 0;
}

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    LOAD(CoInitializeEx);
    LOAD(CoUninitialize);
    LOAD(CoCreateFreeThreadedMarshaler);
    LOAD(CreateStreamOnHGlobal);
    LOAD(CoGetMarshalSizeMax);
    LOAD(CoMarshalInterface);
    LOAD(CoUnmarshalInterface);
    LOAD(CoReleaseMarshalData);
    LOAD(CoCreateInstance);
    CHECK(pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);
    CHECK(pCoCreateFreeThreadedMarshaler(&primary, &inner) == S_OK && inner);
    IStream *stream = NULL;
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &stream) == S_OK);
    ULONG maximum = 0;
    CHECK(pCoGetMarshalSizeMax(&maximum, &requested, &primary, MSHCTX_INPROC, NULL, 0) == S_OK);
    CHECK(maximum == 116 && refs == 1 && !tearoffs);
    CHECK(pCoMarshalInterface(stream, &requested, &primary, MSHCTX_INPROC, NULL, 0) == S_OK);
    CHECK(refs == 1 && tearoffs == 1);
    LARGE_INTEGER zero = {0}, body = {.QuadPart = 48};
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    DWORD record[19];
    ULONG actual = 0;
    CHECK(IStream_Read(stream, record, sizeof(record), &actual) == S_OK && actual == 76);
    CHECK(record[0] == 0x574f454d && record[1] == 4);
    CHECK(!memcmp(record + 2, &requested, sizeof(IID)) && !memcmp(record + 6, &cls_ftm, sizeof(IID)));
    CHECK(record[10] == 0 && record[11] == 28 && record[12] == 0);
    IUnknown *raw = &secondary;
    CHECK(memcmp(record + 13, &raw, sizeof(raw)));
    IMarshal *direct = NULL;
    CHECK(IUnknown_QueryInterface(inner, &marshal, (void **)&direct) == S_OK && direct);
    CHECK(IStream_Seek(stream, body, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IMarshal_ReleaseMarshalData(direct, stream) == RPC_E_INVALID_OBJREF);
    CHECK(IMarshal_Release(direct) == 1 && tearoffs == 1);
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    IUnknown *out = NULL;
    CHECK(pCoUnmarshalInterface(stream, &requested, (void **)&out) == S_OK);
    CHECK(out == &secondary && IUnknown_Release(out) == 0);
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pCoReleaseMarshalData(stream) == RPC_E_INVALID_OBJREF);
    CHECK(IStream_Release(stream) == 0 && refs == 1);

    CHECK(pCoCreateInstance(&cls_global, NULL, CLSCTX_INPROC_SERVER, &iid_global, (void **)&table) == S_OK);
    CHECK(IGlobalInterfaceTable_RegisterInterfaceInGlobal(table, &primary, &requested, &cookie) == S_OK);
    CHECK(cookie && refs == 1 && tearoffs == 1);
    HANDLE worker = CreateThread(NULL, 0, receive, ole, 0, NULL);
    CHECK(worker && WaitForSingleObject(worker, 10000) == WAIT_OBJECT_0);
    DWORD status = 1;
    CHECK(GetExitCodeThread(worker, &status) && status == 0 && CloseHandle(worker));
    CHECK(IGlobalInterfaceTable_GetInterfaceFromGlobal(table, cookie, &unknown, (void **)&out) ==
          E_INVALIDARG);
    CHECK(!out && IGlobalInterfaceTable_Release(table) == 1);
    CHECK(IUnknown_Release(inner) == 0 && refs == 1 && tearoffs == 0);
    pCoUninitialize();
    CHECK(FreeLibrary(ole));
    puts("PASS ftm_global");
    return 0;
}
