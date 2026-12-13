// Exercise conversion callbacks with actual Win64 descriptors and helpers.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <rpc.h>
#include <rpcndr.h>

#define BIND(name)                                                   \
    __typeof__(&name) p_##name = (void *)GetProcAddress(rpc, #name); \
    CHECK(p_##name)
_Static_assert(offsetof(MIDL_STUB_DESC, aXmitQuintuple) == 56, "Win64 descriptor");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, pPresentedType) == 144, "presented object");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, pTransmitType) == 152, "transmitted object");
_Static_assert(sizeof(XMIT_ROUTINE_QUINTUPLE) == 32, "four helper slots");

static MIDL_STUB_MESSAGE stub;
static _Alignas(8) BYTE allocation[32], wire[64];
static BYTE input[10], converted[10];
static unsigned converted_count, released_count, received_count, freed_count, errors;
static BOOL varying;
static const BYTE fixed_type[] = {
    0x08, 0x5c,                              // FC_LONG, FC_PAD
    0x2d, 3,    1, 0, 8, 0, 4, 0, 0xf6, 0xff // FC_TRANSMIT_AS, offset -10
};
static const BYTE variable_type[] = {
    0x2e, 3, 1, 0, 8, 0, 0,    0,    2, 0,   // FC_REPRESENT_AS, variable length
    0x17, 3, 4, 0, 4, 0, 9,    0x5b,         // FC_CSTRUCT, 4-byte count
    0x1b, 0, 1, 0, 9, 0, 0xfc, 0xff, 1, 0x5b // FC_CARRAY, BYTE[count]
};
static void *WINAPI allocate_data(size_t size) {
    if (size != sizeof(allocation))
        return NULL;
    memset(allocation, 0xa5, sizeof(allocation));
    return allocation;
}

static void WINAPI to_wire(PMIDL_STUB_MESSAGE s) {
    if (s != &stub || s->pPresentedType != input + 1 || s->pTransmitType)
        ++errors;
    uint64_t value;
    memcpy(&value, s->pPresentedType, 8);
    DWORD data = varying ? 3 : ((DWORD)value ^ 0x12345678);
    memcpy(converted + 1, &data, 4);
    if (varying)
        memcpy(converted + 5, &value, 3);
    s->pTransmitType = converted + 1;
    ++converted_count;
}

static void WINAPI release_wire(PMIDL_STUB_MESSAGE s) {
    if (s != &stub || s->pTransmitType != converted + 1 || s->pPresentedType != input + 1)
        ++errors;
    memset(converted, 0x55, sizeof(converted));
    ++released_count;
}

static void WINAPI from_wire(PMIDL_STUB_MESSAGE s) {
    if (s != &stub || s->pPresentedType != allocation || !s->pTransmitType ||
        memcmp(s->pPresentedType, "\0\0\0\0\0\0\0\0", 8))
        ++errors;
    DWORD data;
    uint64_t value = 0;
    memcpy(&data, s->pTransmitType, 4);
    if (varying) {
        if (data != 3)
            ++errors;
        memcpy(&value, s->pTransmitType + 4, 3);
    } else {
        value = data ^ 0x12345678;
    }
    memcpy(s->pPresentedType, &value, 8);
    ++received_count;
}

static void WINAPI release_local(PMIDL_STUB_MESSAGE s) {
    if (s != &stub || s->pPresentedType != allocation || s->pTransmitType)
        ++errors;
    memset(s->pPresentedType, 0, 8);
    ++freed_count;
}

int main(void) {
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    BIND(NdrClientInitializeNew);
    BIND(NdrXmitOrRepAsBufferSize);
    BIND(NdrXmitOrRepAsMemorySize);
    BIND(NdrXmitOrRepAsMarshall);
    BIND(NdrXmitOrRepAsUnmarshall);
    BIND(NdrXmitOrRepAsFree);

    XMIT_ROUTINE_QUINTUPLE table[2] = {{0}, {to_wire, from_wire, release_wire, release_local}};
    MIDL_STUB_DESC desc = {0};
    desc.pfnAllocate = allocate_data;
    desc.aXmitQuintuple = table;
    const uint64_t value = 0xabcdef;
    memcpy(input + 1, &value, 8);
    for (varying = FALSE; varying <= TRUE; ++varying) {
        const BYTE *type = varying ? variable_type : fixed_type + 2;
        const unsigned length = varying ? 15 : 8;
        RPC_MESSAGE msg = {0};
        p_NdrClientInitializeNew(&msg, &stub, &desc, 0);
        msg.Buffer = wire;
        msg.BufferLength = sizeof(wire);
        stub.BufferStart = wire;
        stub.BufferEnd = wire + sizeof(wire);
        stub.pPresentedType = input;
        stub.pTransmitType = converted;
        stub.BufferLength = 1;
        stub.MemorySize = 3;
        memset(wire, 0xa5, sizeof(wire));
        converted_count = released_count = received_count = freed_count = 0;
        p_NdrXmitOrRepAsBufferSize(&stub, input + 1, type);
        CHECK(!errors && stub.BufferLength == length);
        CHECK(converted_count == (varying ? 1u : 0u) && released_count == converted_count);
        stub.Buffer = wire + 1;
        CHECK(!p_NdrXmitOrRepAsMarshall(&stub, input + 1, type));
        CHECK(!errors && stub.Buffer == wire + length && wire[length] == 0xa5);
        CHECK(converted_count == (varying ? 2u : 1u) && released_count == converted_count);
        CHECK(stub.pPresentedType == input && stub.pTransmitType == converted);
        CHECK(wire[0] == 0xa5 && !memcmp(wire + 1, "\0\0\0", 3));
        DWORD first;
        memcpy(&first, wire + 4, 4);
        CHECK(first == (varying ? 3 : ((DWORD)value ^ 0x12345678)));
        if (varying)
            CHECK(!memcmp(wire + 12, &value, 3));
        stub.Buffer = wire + 1;
        CHECK(p_NdrXmitOrRepAsMemorySize(&stub, type) == 11);
        CHECK(stub.Buffer == wire + length && stub.MemorySize == 11);
        stub.Buffer = wire + 1;
        BYTE *output = input + 1;
        CHECK(!p_NdrXmitOrRepAsUnmarshall(&stub, &output, type, 1));
        CHECK(!errors && received_count == 1 && output == allocation);
        CHECK(!memcmp(output, &value, 8) && stub.Buffer == wire + length);
        p_NdrXmitOrRepAsFree(&stub, output, type);
        CHECK(!errors && freed_count == 1 && !memcmp(output, "\0\0\0\0\0\0\0\0", 8));
        CHECK(stub.pPresentedType == input && stub.pTransmitType == converted);
    }
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_xmit");
    return 0;
}
