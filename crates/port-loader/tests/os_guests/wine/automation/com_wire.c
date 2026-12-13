// Standard COM OBJREF, IMarshal and WdtpInterfacePointer ABI, including a
// guest-owned IUnknown crossing threads inside the MTA.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define COBJMACROS
#include "check.h"
#include <ole2.h>

#define BIND(mod, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(mod, #symbol); \
    CHECK(symbol != NULL)
#define FORWARD(result, symbol, ...)        \
    BIND(com, result, symbol, __VA_ARGS__); \
    CHECK(GetProcAddress(ole, #symbol) != NULL)

static const IID unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID marshal_iid = {3, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID custom = {0xca76c234, 0xc99c, 0x4426, {0x95, 0x1d, 0x14, 0x91, 0xad, 0xf2, 0xc8, 0xda}};
static const IID zero = {0};
static volatile LONG refs = 1;
static volatile DWORD last_query;

static ULONG WINAPI add_ref(IUnknown *self) {
    (void)self;
    return InterlockedIncrement(&refs);
}

static ULONG WINAPI release(IUnknown *self) {
    (void)self;
    return InterlockedDecrement(&refs);
}

static HRESULT WINAPI query(IUnknown *self, REFIID iid, void **out) {
    last_query = GetCurrentThreadId();
    if (!memcmp(iid, &unknown, sizeof(IID)) || !memcmp(iid, &custom, sizeof(IID))) {
        *out = self;
        add_ref(self);
        return S_OK;
    }
    *out = NULL;
    return E_NOINTERFACE;
}

static IUnknownVtbl vtable = {query, add_ref, release};
static IUnknown object = {&vtable};

struct Receive {
    HMODULE com;
    IStream *stream;
};

static DWORD WINAPI receive(void *arg) {
    struct Receive *ctx = arg;
    BIND(ctx->com, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ctx->com, void, CoUninitialize, void);
    BIND(ctx->com, HRESULT, CoGetInterfaceAndReleaseStream, IStream *, REFIID, void **);
    CHECK(CoInitializeEx(NULL, COINIT_MULTITHREADED) == S_OK);
    IUnknown *out = NULL;
    CHECK(CoGetInterfaceAndReleaseStream(ctx->stream, &zero, (void **)&out) == S_OK);
    CHECK(out == &object && last_query == GetCurrentThreadId());
    CHECK(IUnknown_Release(out) == 1);
    CoUninitialize();
    return 0;
}

int main(void) {
    HMODULE com = LoadLibraryW(L"combase.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(com && ole);
    BIND(ole, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ole, void, CoUninitialize, void);
    BIND(ole, HRESULT, CreateStreamOnHGlobal, HGLOBAL, BOOL, IStream **);
    BIND(com, HRESULT, InternalCoStdMarshalObject, REFIID, DWORD, void *, void **);
    FORWARD(HRESULT, CoGetMarshalSizeMax, ULONG *, REFIID, IUnknown *, DWORD, void *, DWORD);
    FORWARD(HRESULT, CoGetStandardMarshal, REFIID, IUnknown *, DWORD, void *, DWORD, IMarshal **);
    FORWARD(HRESULT, CoMarshalInterface, IStream *, REFIID, IUnknown *, DWORD, void *, DWORD);
    FORWARD(HRESULT, CoUnmarshalInterface, IStream *, REFIID, void **);
    FORWARD(HRESULT, CoReleaseMarshalData, IStream *);
    FORWARD(HRESULT, CoDisconnectObject, IUnknown *, DWORD);
    FORWARD(HRESULT, CoMarshalInterThreadInterfaceInStream, REFIID, IUnknown *, IStream **);
    FORWARD(HRESULT, CoGetInterfaceAndReleaseStream, IStream *, REFIID, void **);
    FORWARD(ULONG, WdtpInterfacePointer_UserSize, ULONG *, ULONG, ULONG, IUnknown *, REFIID);
    FORWARD(BYTE *, WdtpInterfacePointer_UserMarshal, ULONG *, ULONG, BYTE *, IUnknown *, REFIID);
    FORWARD(BYTE *, WdtpInterfacePointer_UserUnmarshal, ULONG *, BYTE *, IUnknown **, REFIID);
    FORWARD(void, WdtpInterfacePointer_UserFree, IUnknown *);
    CHECK(CoInitializeEx(NULL, COINIT_MULTITHREADED) == S_OK);
    IStream *stream = NULL;
    IUnknown *out = NULL;
    CHECK(CreateStreamOnHGlobal(NULL, TRUE, &stream) == S_OK);
    const DWORD context = MSHCTX_INPROC;
    ULONG size = 0;
    CHECK(CoGetMarshalSizeMax(&size, &custom, &object, context, NULL, 0) == S_OK);
    CHECK(size == 68 && refs == 1);

    CHECK(CoMarshalInterface(stream, &custom, &object, context, NULL, MSHLFLAGS_TABLESTRONG) == S_OK);
    CHECK(refs == 2);
    LARGE_INTEGER rewind_to = {0};
    for (int i = 0; i < 2; ++i) {
        CHECK(IStream_Seek(stream, rewind_to, STREAM_SEEK_SET, NULL) == S_OK);
        CHECK(CoUnmarshalInterface(stream, &unknown, (void **)&out) == S_OK);
        CHECK(out == &object && IUnknown_Release(out) == 2);
    }
    CHECK(IStream_Seek(stream, rewind_to, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(CoReleaseMarshalData(stream) == S_OK && refs == 1);
    CHECK(IStream_Seek(stream, rewind_to, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(FAILED(CoUnmarshalInterface(stream, &custom, (void **)&out)));
    CHECK(!out && refs == 1);

    IMarshal *marshal = NULL;
    CHECK(InternalCoStdMarshalObject(&marshal_iid, context, NULL, (void **)&marshal) == S_OK);
    CHECK(IMarshal_Release(marshal) == 0);
    CHECK(CoGetStandardMarshal(&unknown, &object, context, NULL, 0, &marshal) == S_OK);
    CLSID cls;
    CHECK(IMarshal_GetUnmarshalClass(marshal, &custom, &object, context, NULL, 0, &cls) == S_OK);
    CHECK(cls.Data1 == 0x17);
    DWORD n = 0;
    CHECK(IMarshal_GetMarshalSizeMax(marshal, &custom, &object, context, NULL, 0, &n) == S_OK);
    CHECK(n == size);
    CHECK(IStream_Seek(stream, rewind_to, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IMarshal_MarshalInterface(marshal, stream, &custom, &object, context, NULL, 0) == S_OK);
    CHECK(IStream_Seek(stream, rewind_to, STREAM_SEEK_SET, NULL) == S_OK);
    ULONG bytes = 0;
    DWORD record[17];
    CHECK(IStream_Read(stream, record, sizeof(record), &bytes) == S_OK);
    CHECK(bytes == 68 && record[0] == 0x574f454d && record[1] == 1);
    CHECK(!memcmp(record + 2, &custom, sizeof(IID)));
    CHECK(record[6] == 0 && record[7] == 5 && record[16] == 0);
    CHECK(IStream_Seek(stream, rewind_to, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IMarshal_UnmarshalInterface(marshal, stream, &custom, (void **)&out) == S_OK);
    CHECK(out == &object && IUnknown_Release(out) == 1);
    CHECK(IMarshal_Release(marshal) == 0 && IStream_Release(stream) == 0);

    ULONG cb[8] = {MSHCTX_DIFFERENTMACHINE};
    DWORD wire[22];
    memset(wire, 0xcc, sizeof(wire));
    BYTE *p = (BYTE *)wire + 1;
    CHECK(WdtpInterfacePointer_UserSize(cb, context, 1, &object, &custom) == 80);
    CHECK(WdtpInterfacePointer_UserMarshal(cb, context, p, &object, &custom) == p + 79);
    CHECK(wire[0] == 0xcccccccc && wire[1] == 68 && wire[2] == 68);
    CHECK(wire[3] == 0x574f454d && wire[20] == 0xcccccccc);
    out = NULL;
    CHECK(WdtpInterfacePointer_UserUnmarshal(cb, p, &out, &zero) == p + 79);
    CHECK(out == &object && refs == 2);
    WdtpInterfacePointer_UserFree(out);
    CHECK(refs == 1);

    CHECK(CoMarshalInterThreadInterfaceInStream(&custom, &object, &stream) == S_OK);
    CHECK(CoDisconnectObject(&object, 0) == S_OK && refs == 1);
    CHECK(FAILED(CoGetInterfaceAndReleaseStream(stream, &zero, (void **)&out)));
    CHECK(!out && refs == 1);
    CHECK(CoMarshalInterThreadInterfaceInStream(&custom, &object, &stream) == S_OK);
    CHECK(refs == 2);
    struct Receive args = {com, stream};
    HANDLE thread = CreateThread(NULL, 0, receive, &args, 0, NULL);
    CHECK(thread && WaitForSingleObject(thread, 10000) == WAIT_OBJECT_0);
    DWORD code = 1;
    CHECK(GetExitCodeThread(thread, &code) && code == 0);
    CHECK(CloseHandle(thread) && refs == 1);
    CoUninitialize();
    CHECK(FreeLibrary(ole) && FreeLibrary(com));
    puts("PASS com_wire");
    return 0;
}
