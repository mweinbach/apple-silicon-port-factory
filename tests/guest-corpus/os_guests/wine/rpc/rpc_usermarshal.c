// Exercise the x64 callback bridge and reentrant NdrGetUserMarshalInfo.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <rpc.h>
#include <rpcndr.h>

#define BIND(name)                                                   \
    __typeof__(&name) p_##name = (void *)GetProcAddress(rpc, #name); \
    CHECK(p_##name)
_Static_assert(offsetof(MIDL_STUB_DESC, aUserMarshalQuadruple) == 104, "Win64 descriptor");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, dwDestContext) == 196, "Win64 stub context");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, PointerLength) == 188, "Win64 deferred size");
_Static_assert(sizeof(USER_MARSHAL_CB) == 48, "Win64 callback");

static __typeof__(&NdrGetUserMarshalInfo) get_info;
static MIDL_STUB_MESSAGE stub;
static _Alignas(8) BYTE wire[64], allocation[32];
static const BYTE variable[] = {0xb4, 0x83, 1, 0, 8, 0, 0, 0, 0, 0};
static const BYTE fixed[] = {0xb4, 0x43, 1, 0, 8, 0, 8, 0, 0, 0};
static DWORD seen, errors;
static const uint64_t mask = 0xfedcba9876543210ULL;

static void *WINAPI allocate_data(size_t size) {
    if (size != sizeof(allocation))
        return NULL;
    seen |= 16;
    memset(allocation, 0xa5, sizeof(allocation));
    return allocation;
}

static void inspect(ULONG *flags, USER_MARSHAL_CB_TYPE kind, BYTE *body) {
    USER_MARSHAL_CB *cb = (void *)flags;
    NDR_USER_MARSHAL_INFO info = {0};
    if (*flags != 0x00100003 || cb->Signature != 0x55535243 || cb->pStubMsg != &stub || cb->CBType != kind ||
        cb->pFormat != variable || cb->pReserve || cb->pTypeFormat || get_info(flags, 1, &info) ||
        info.InformationLevel != 1 || info.Level1.pfnAllocate != allocate_data ||
        info.Level1.Buffer != body || info.Level1.BufferSize != (body ? 40u : 0u) ||
        (body && (body != wire + 24 || stub.PointerBufferMark)))
        ++errors;
    seen |= 1u << kind;
}

static ULONG WINAPI user_size(ULONG *flags, ULONG start, void *object) {
    inspect(flags, USER_MARSHAL_CB_BUFFER_SIZE, NULL);
    if (!object || start != 24 || stub.BufferLength != 24 || stub.PointerLength)
        ++errors;
    return start + 8;
}

static BYTE *WINAPI user_write(ULONG *flags, BYTE *body, void *object) {
    inspect(flags, USER_MARSHAL_CB_MARSHALL, body);
    uint64_t value;
    memcpy(&value, object, 8);
    value ^= mask;
    memcpy(body, &value, 8);
    return body + 8;
}

static BYTE *WINAPI user_read(ULONG *flags, BYTE *body, void *object) {
    inspect(flags, USER_MARSHAL_CB_UNMARSHALL, body);
    uint64_t value;
    memcpy(&value, object, 8);
    if (value)
        ++errors;
    memcpy(&value, body, 8);
    value ^= mask;
    memcpy(object, &value, 8);
    return body + 8;
}

static void WINAPI user_free(ULONG *flags, void *object) {
    inspect(flags, USER_MARSHAL_CB_FREE, NULL);
    memset(object, 0, 8);
}

int main(void) {
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    BIND(NdrClientInitializeNew);
    BIND(NdrUserMarshalBufferSize);
    BIND(NdrUserMarshalMarshall);
    BIND(NdrUserMarshalMemorySize);
    BIND(NdrUserMarshalUnmarshall);
    BIND(NdrUserMarshalFree);
    get_info = (void *)GetProcAddress(rpc, "NdrGetUserMarshalInfo");
    CHECK(get_info);

    USER_MARSHAL_ROUTINE_QUADRUPLE table[2] = {{0}, {user_size, user_write, user_read, user_free}};
    MIDL_STUB_DESC desc = {0};
    RPC_MESSAGE msg = {0};
    desc.pfnAllocate = allocate_data;
    desc.aUserMarshalQuadruple = table;
    p_NdrClientInitializeNew(&msg, &stub, &desc, 0);
    msg.Buffer = wire;
    msg.BufferLength = sizeof(wire);
    stub.BufferStart = wire;
    stub.BufferEnd = wire + sizeof(wire);
    stub.dwDestContext = 3;
    const uint64_t value = 0x1122334455667788ULL;
    BYTE input[10] = {0};
    memcpy(input + 1, &value, 8);
    stub.BufferLength = 1;
    stub.PointerLength = 17;
    p_NdrUserMarshalBufferSize(&stub, input + 1, variable);
    CHECK(!errors && seen == 1 && stub.BufferLength == 8 && stub.PointerLength == 32);

    memset(wire, 0xa5, sizeof(wire));
    stub.Buffer = wire + 1;
    stub.PointerBufferMark = wire + 17;
    CHECK(!p_NdrUserMarshalMarshall(&stub, input + 1, variable));
    CHECK(!errors && seen == 3 && stub.Buffer == wire + 8 && stub.PointerBufferMark == wire + 32);
    CHECK(wire[0] == 0xa5 && !memcmp(wire + 1, "\0\0\0User", 7) && wire[16] == 0xa5);
    CHECK(!memcmp(wire + 17, "\0\0\0\0\0\0\0", 7) && wire[32] == 0xa5);
    uint64_t encoded;
    memcpy(&encoded, wire + 24, 8);
    CHECK(encoded == (value ^ mask));

    stub.Buffer = wire + 1;
    stub.PointerBufferMark = wire + 17;
    BYTE *output = input + 1;
    CHECK(!p_NdrUserMarshalUnmarshall(&stub, &output, variable, 1));
    CHECK(!errors && seen == 23 && output == allocation && !memcmp(output, &value, 8));
    CHECK(stub.Buffer == wire + 8 && stub.PointerBufferMark == wire + 32);
    p_NdrUserMarshalFree(&stub, output, variable);
    CHECK(!errors && seen == 31 && !memcmp(output, "\0\0\0\0\0\0\0\0", 8));

    stub.Buffer = wire + 1;
    stub.PointerBufferMark = NULL;
    stub.MemorySize = 7;
    CHECK(p_NdrUserMarshalMemorySize(&stub, fixed) == 15);
    CHECK(stub.Buffer == wire + 16 && stub.MemorySize == 15);
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_usermarshal");
    return 0;
}
