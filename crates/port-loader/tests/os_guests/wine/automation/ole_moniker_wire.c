// A local moniker can wrap one live transfer. Its two headers, the outer
// class and the inner identity are all required, even for explicit release.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>

#define LOAD(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(ole, #name); \
    CHECK(p##name)
#define OLEID(n) {n, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}}
static const GUID iid_unknown = OLEID(0), iid_moniker = OLEID(15), iid_marshal = OLEID(3);
static const GUID iid_stream = OLEID(12), cls_objref = OLEID(0x327), cls_pointer = OLEID(0x306);

// The Win64 OBJREF bound includes the largest union arm, OR_HANDLER.
// The actual custom payload includes only the fixed OR_CUSTOM fields.
struct Handler {
    DWORD signature, flags;
    GUID iid;
    DWORD std_flags, refs;
    UINT64 oxid, oid;
    GUID ipid, clsid;
    WORD entries, security_offset, first;
};
struct Custom {
    DWORD signature, flags;
    GUID iid, clsid;
    DWORD extension, size;
    BYTE inner[68];
};
_Static_assert(sizeof(struct Handler) == 88, "Win64 OBJREF allocation");
_Static_assert(sizeof(struct Custom) == 116, "local custom OBJREF wire size");
static const LARGE_INTEGER zero = {0};

static int replace_wire(IStream *wire, const struct Custom *data) {
    ULONG written = 0;
    CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(IStream_Write(wire, data, sizeof(*data), &written) == S_OK && written == sizeof(*data));
    CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
    return 0;
}

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    LOAD(CoInitializeEx);
    LOAD(CoUninitialize);
    LOAD(CreateStreamOnHGlobal);
    LOAD(CreateObjrefMoniker);
    LOAD(CreatePointerMoniker);
    LOAD(CoGetMarshalSizeMax);
    LOAD(CoMarshalInterface);
    LOAD(CoUnmarshalInterface);
    LOAD(CoReleaseMarshalData);
    LOAD(CoDisconnectObject);
    LOAD(BindMoniker);
    CHECK(pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);
    IStream *target = NULL, *wire = NULL;
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &target) == S_OK);
    CHECK(pCreateStreamOnHGlobal(NULL, TRUE, &wire) == S_OK);
    IMoniker *sender[2];
    struct Custom packets[2];
    CHECK(pCreateObjrefMoniker((IUnknown *)target, &sender[0]) == S_OK);
    CHECK(pCreatePointerMoniker((IUnknown *)target, &sender[1]) == S_OK);
    for (int i = 0; i < 2; i++) {
        struct Custom *data = &packets[i];
        IUnknown *object = (IUnknown *)sender[i];
        ULONG maximum = 0;
        CHECK(pCoGetMarshalSizeMax(&maximum, &iid_moniker, object, MSHCTX_INPROC, NULL, i) == S_OK);
        CHECK(maximum == sizeof(struct Handler) + sizeof(data->inner));
        CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
        CHECK(pCoMarshalInterface(wire, &iid_moniker, object, MSHCTX_INPROC, NULL, i) == S_OK);
        CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
        ULONG got = 0;
        CHECK(IStream_Read(wire, data, sizeof(*data), &got) == S_OK && got == sizeof(*data));
        CHECK(data->signature == 0x574f454d && data->flags == 4);
        CHECK(!memcmp(&data->iid, &iid_moniker, sizeof(GUID)));
        CHECK(!memcmp(&data->clsid, i ? &cls_pointer : &cls_objref, sizeof(GUID)));
        CHECK(data->extension == 0 && data->size == sizeof(data->inner));
        CHECK(!memcmp(data->inner, "MEOW", 4));
        CHECK(!memcmp(data->inner + 8, &iid_unknown, sizeof(GUID)));
    }

    void *out = NULL;
    for (int change = 0; change < 6; change++) {
        struct Custom edited = packets[0];
        switch (change) {
        case 0:
            edited.clsid = cls_pointer;
            break;
        case 1:
            edited.clsid = iid_stream;
            break;
        case 2:
            edited.iid = iid_unknown;
            break;
        case 3:
            edited.extension = 1;
            break;
        case 4:
            edited.size--;
            break;
        case 5:
            memcpy(edited.inner, packets[1].inner, sizeof(edited.inner));
            break;
        }
        CHECK(!replace_wire(wire, &edited));
        out = target;
        CHECK(pCoUnmarshalInterface(wire, &iid_moniker, &out) == RPC_E_INVALID_OBJREF && !out);
        CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
        CHECK(pCoReleaseMarshalData(wire) == RPC_E_INVALID_OBJREF);
    }
    CHECK(!replace_wire(wire, &packets[0]));
    LARGE_INTEGER inner = {.QuadPart = 48};
    CHECK(IStream_Seek(wire, inner, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pCoUnmarshalInterface(wire, &iid_unknown, &out) == RPC_E_INVALID_OBJREF && !out);

    CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pCoUnmarshalInterface(wire, &iid_marshal, &out) == S_OK && out);
    IMarshal *marshaler = out;
    IMoniker *copy = NULL;
    CHECK(IMarshal_QueryInterface(marshaler, &iid_moniker, (void **)&copy) == S_OK && copy != sender[0]);
    IMarshal_Release(marshaler);
    CHECK(pBindMoniker(copy, 0, &iid_stream, &out) == S_OK && out == target);
    IStream_Release((IStream *)out);
    CHECK(IMoniker_Release(copy) == 0);
    CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pCoUnmarshalInterface(wire, &iid_moniker, &out) == CO_E_OBJNOTCONNECTED && !out);

    CHECK(!replace_wire(wire, &packets[1]));
    CHECK(pCoUnmarshalInterface(wire, &iid_stream, &out) == E_NOINTERFACE && !out);
    CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pCoUnmarshalInterface(wire, &iid_unknown, &out) == S_OK && out != target);
    CHECK(IUnknown_Release((IUnknown *)out) == 0);
    CHECK(pCoDisconnectObject((IUnknown *)target, 0) == S_OK);
    CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pCoUnmarshalInterface(wire, &iid_moniker, &out) == CO_E_OBJNOTCONNECTED && !out);
    CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pCoReleaseMarshalData(wire) == RPC_E_INVALID_OBJREF);

    CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pCoMarshalInterface(wire, &iid_unknown, (IUnknown *)sender[0], MSHCTX_INPROC, NULL, 0) == S_OK);
    CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pCoReleaseMarshalData(wire) == S_OK);
    CHECK(IStream_Seek(wire, zero, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(pCoReleaseMarshalData(wire) == RPC_E_INVALID_OBJREF);
    CHECK(IMoniker_Release(sender[0]) == 0);
    CHECK(IMoniker_Release(sender[1]) == 0);
    CHECK(IStream_Release(wire) == 0);
    CHECK(IStream_Release(target) == 0);
    pCoUninitialize();
    CHECK(FreeLibrary(ole));
    puts("PASS ole_moniker_wire");
    return 0;
}
