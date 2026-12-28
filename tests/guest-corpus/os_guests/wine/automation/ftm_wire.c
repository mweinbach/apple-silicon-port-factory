// Direct in-process IMarshal, without an ambient CoInitializeEx.
// Check the token's one-shot and strong-table lifetimes independently.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define COBJMACROS
#include "check.h"
#include <ole2.h>

#define BIND(mod, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(mod, #symbol); \
    CHECK(symbol != NULL)

static const IID unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID marshal_iid = {3, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID custom = {0x8bd47af3, 0xd200, 0x44be, {0x99, 0x09, 0x49, 0x58, 0x12, 0x6b, 0x60, 0xe0}};
static volatile LONG refs = 1;
static ULONG WINAPI addref(IUnknown *self) {
    (void)self;
    return InterlockedIncrement(&refs);
}
static ULONG WINAPI release(IUnknown *self) {
    (void)self;
    return InterlockedDecrement(&refs);
}
static HRESULT WINAPI query(IUnknown *self, REFIID id, void **out) {
    if (!memcmp(id, &unknown, sizeof(*id)) || !memcmp(id, &custom, sizeof(*id))) {
        *out = self;
        addref(self);
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}
static IUnknownVtbl table = {query, addref, release};
static IUnknown object = {&table};

static int direct(HMODULE ole) {
    BIND(ole, HRESULT, CoCreateFreeThreadedMarshaler, IUnknown *, IUnknown **);
    BIND(ole, HRESULT, CreateStreamOnHGlobal, HGLOBAL, BOOL, IStream **);
    IUnknown *inner = NULL;
    IMarshal *marshal = NULL;
    IStream *stream = NULL;
    CHECK(CoCreateFreeThreadedMarshaler(NULL, &inner) == S_OK);
    CHECK(IUnknown_QueryInterface(inner, &marshal_iid, (void **)&marshal) == S_OK);
    CHECK(IUnknown_Release(inner) == 1);
    CHECK(CreateStreamOnHGlobal(NULL, TRUE, &stream) == S_OK);

    const DWORD ctx = MSHCTX_INPROC;
    CLSID cls;
    CHECK(IMarshal_GetUnmarshalClass(marshal, &custom, &object, ctx, NULL, 0, &cls) == S_OK);
    CHECK(cls.Data1 == 0x33a);
    CHECK(IMarshal_GetUnmarshalClass(marshal, &custom, &object, MSHCTX_LOCAL, NULL, 0, &cls) == S_OK);
    CHECK(cls.Data1 == 0x17);
    DWORD size = 0;
    CHECK(IMarshal_GetMarshalSizeMax(marshal, &custom, &object, ctx, NULL, 0, &size) == S_OK);
    CHECK(size == 28);
    CHECK(
        FAILED(IMarshal_MarshalInterface(marshal, stream, &custom, &object, ctx, NULL, MSHLFLAGS_TABLEWEAK)));
    CHECK(refs == 1);
    CHECK(IMarshal_MarshalInterface(marshal, stream, &custom, &object, ctx, NULL, 0) == S_OK);
    CHECK(refs == 2);
    LARGE_INTEGER zero = {0};
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    DWORD record[7];
    ULONG received = 0;
    CHECK(IStream_Read(stream, record, sizeof(record), &received) == S_OK);
    CHECK(received == size && !record[0]);
    IUnknown *address = &object;
    CHECK(memcmp(record + 1, &address, sizeof(address)));
    CHECK(record[3] || record[4] || record[5] || record[6]);
    IUnknown *out = &object;
    ULONG written = 0;
    record[1] ^= 1;
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IStream_Write(stream, record, sizeof(record), &written) == S_OK && written == 28);
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(FAILED(IMarshal_UnmarshalInterface(marshal, stream, &unknown, (void **)&out)));
    CHECK(!out && refs == 2);
    record[1] ^= 1;
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IStream_Write(stream, record, sizeof(record), &written) == S_OK && written == 28);
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IMarshal_UnmarshalInterface(marshal, stream, &unknown, (void **)&out) == S_OK);
    CHECK(out == &object && IUnknown_Release(out) == 1);
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(FAILED(IMarshal_UnmarshalInterface(marshal, stream, &unknown, (void **)&out)));
    CHECK(!out && refs == 1);

    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IMarshal_MarshalInterface(marshal, stream, &custom, &object, ctx, NULL, MSHLFLAGS_TABLESTRONG) ==
          S_OK);
    for (int i = 0; i < 2; ++i) {
        CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
        CHECK(IMarshal_UnmarshalInterface(marshal, stream, &custom, (void **)&out) == S_OK);
        CHECK(out == &object && IUnknown_Release(out) == 2);
    }
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IMarshal_ReleaseMarshalData(marshal, stream) == S_OK);
    CHECK(refs == 1);
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(FAILED(IMarshal_ReleaseMarshalData(marshal, stream)));
    CHECK(refs == 1);
    CHECK(IMarshal_Release(marshal) == 0 && IStream_Release(stream) == 0);
    return 0;
}

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    CHECK(!direct(ole));
    CHECK(FreeLibrary(ole));
    puts("PASS ftm_wire");
    return 0;
}
