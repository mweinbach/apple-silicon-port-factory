// Self-contained Win64 NDR32 descriptor, scalar and aggregate conversion checks.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <stddef.h>

_Static_assert(offsetof(RPC_MESSAGE, DataRepresentation) == 8, "RPC drep");
_Static_assert(offsetof(RPC_MESSAGE, Buffer) == 16, "RPC buffer");
_Static_assert(offsetof(RPC_MESSAGE, BufferLength) == 24, "RPC length");
_Static_assert(offsetof(RPC_MESSAGE, TransferSyntax) == 32, "RPC syntax");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, IsClient) == 56, "client flag");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, StubDesc) == 168, "type descriptor");
_Static_assert(offsetof(MIDL_STUB_DESC, pFormatTypes) == 64, "type table");
_Static_assert(sizeof(RPC_MESSAGE) == 80, "RPC message");
_Static_assert(sizeof(MIDL_STUB_MESSAGE) == 400, "stub message");

static int rpc_convert(void) {
    HMODULE module = LoadLibraryA("rpcrt4.dll");
    CHECK(module);
    __typeof__(&NdrConvert) legacy = (void *)GetProcAddress(module, "NdrConvert");
    __typeof__(&NdrConvert2) counted = (void *)GetProcAddress(module, "NdrConvert2");
    __typeof__(&NdrSimpleTypeUnmarshall) unmarshal =
        (void *)GetProcAddress(module, "NdrSimpleTypeUnmarshall");
    CHECK(legacy && counted && unmarshal);
    _Alignas(8) BYTE wire[16] = {1, 2, 3, 4, 0xaa, 0xbb, 0xcc, 0xdd, 0x7f, 0xf8, 0, 0, 0, 0, 0x12, 0x34};
    RPC_MESSAGE msg = {0};
    msg.Buffer = wire;
    msg.BufferLength = sizeof(wire);
    msg.DataRepresentation = NDR_BIG_ENDIAN;
    MIDL_STUB_MESSAGE stub = {0};
    stub.RpcMsg = &msg;
    stub.Buffer = stub.BufferStart = wire;
    stub.BufferEnd = wire + sizeof(wire);
    const BYTE old[] = {0x4e, 8, 0x4e, 12, 0x53, 6};
    legacy(&stub, old);
    const BYTE expected[] = {4, 3, 2, 1, 0xaa, 0xbb, 0xcc, 0xdd, 0x34, 0x12, 0, 0, 0, 0, 0xf8, 0x7f};
    CHECK(!memcmp(wire, expected, sizeof(wire)));
    CHECK(stub.Buffer == wire && msg.Buffer == wire && msg.BufferLength == sizeof(wire));
    DWORD scalar = 0;
    unmarshal(&stub, (BYTE *)&scalar, 8);
    CHECK(scalar == 0x01020304 && stub.Buffer == wire + 4);
    uint64_t payload = 0;
    unmarshal(&stub, (BYTE *)&payload, 12);
    CHECK(payload == UINT64_C(0x7ff8000000001234) && stub.Buffer == wire + 16);
    const BYTE response[] = {0x12, 0x34, 0xaa, 0xbb, 0x6a, 0x6b, 0x6c, 0x6d};
    memcpy(wire, response, sizeof(response));
    stub.IsClient = 1;
    stub.Buffer = wire;
    stub.BufferEnd = wire + sizeof(response);
    msg.BufferLength = sizeof(response);
    const BYTE args[] = {0x48, 0, 0, 0, 11, 0, 0x50, 0x21, 8, 0, 7, 0, 0x70, 0, 16, 0, 8, 0};
    counted(&stub, args, 3);
    const BYTE reply[] = {0x34, 0x12, 0xaa, 0xbb, 0x6d, 0x6c, 0x6b, 0x6a};
    CHECK(!memcmp(wire, reply, sizeof(reply)) && stub.Buffer == wire);
    msg.DataRepresentation = NDR_LOCAL_DATA_REPRESENTATION;
    counted(&stub, args, 3);
    CHECK(!memcmp(wire, reply, sizeof(reply)));
    __typeof__(&NdrSimpleStructUnmarshall) record =
        (void *)GetProcAddress(module, "NdrSimpleStructUnmarshall");
    __typeof__(&NdrConformantArrayUnmarshall) array =
        (void *)GetProcAddress(module, "NdrConformantArrayUnmarshall");
    __typeof__(&NdrConformantStringUnmarshall) string =
        (void *)GetProcAddress(module, "NdrConformantStringUnmarshall");
    CHECK(record && array && string);
    _Alignas(8) BYTE request[] = {
        1, 2, 3, 4, 5, 6, 0xca, 0xfe, 0, 0, 0, 2,    0x01, 0x20, 0x23, 0x45, 0,
        0, 0, 3, 0, 0, 0, 0,    0,    0, 0, 3, 0x03, 0xa9, 0x67, 0x71, 0,    0,
    };
    const BYTE targets[] = {
        0x15, 3, 8, 0, 8, 6, 0x3e, 0x5b, 0x1b, 1, 2, 0, 0x40, 0, 2, 0, 7, 0x5b, 0x25, 0x5c,
    };
    MIDL_STUB_DESC desc = {0};
    desc.pFormatTypes = targets;
    stub.StubDesc = &desc;
    msg.DataRepresentation = NDR_BIG_ENDIAN;
    stub.IsClient = 0;
    msg.Buffer = stub.Buffer = stub.BufferStart = request;
    msg.BufferLength = sizeof(request);
    stub.BufferEnd = request + sizeof(request);
    const BYTE proc[] = {0x4d, 1, 0, 0, 0x4d, 1, 8, 0, 0x4d, 1, 18, 0, 0x5b};
    legacy(&stub, proc);
    CHECK(stub.Buffer == request && msg.BufferLength == sizeof(request));
    BYTE *record_data = NULL, *array_data = NULL, *text_data = NULL;
    CHECK(record(&stub, &record_data, targets, 0) == NULL);
    const BYTE values[] = {4, 3, 2, 1, 6, 5, 0xca, 0xfe};
    CHECK(record_data == request && !memcmp(record_data, values, sizeof(values)));
    CHECK(array(&stub, &array_data, targets + 8, 0) == NULL);
    const WORD expected_values[] = {0x0120, 0x2345};
    CHECK(stub.MaxCount == 2 && array_data == request + 12 &&
          !memcmp(array_data, expected_values, sizeof(expected_values)));
    CHECK(string(&stub, &text_data, targets + 18, 0) == NULL);
    const WCHAR expected_text[] = {0x03a9, 0x6771, 0};
    CHECK(stub.MaxCount == 3 && stub.ActualCount == 3 && text_data == request + 28);
    CHECK(!memcmp(text_data, expected_text, sizeof(expected_text)) && stub.Buffer == stub.BufferEnd);
    CHECK(FreeLibrary(module));
    return 0;
}

int main(void) {
    CHECK(rpc_convert() == 0);
    puts("PASS rpc_convert");
    return 0;
}
