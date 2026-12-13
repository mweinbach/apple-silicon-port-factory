// Self-checking AMD64 descriptor and ownership probe for local [byte_count].
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <rpc.h>
#include <rpcndr.h>

#define BIND(name)                                                   \
    __typeof__(&name) p_##name = (void *)GetProcAddress(rpc, #name); \
    CHECK(p_##name)
_Static_assert(offsetof(MIDL_STUB_MESSAGE, StackTop) == 136, "argument base");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, CorrDespIncrement) == 96, "robust increment");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, pfnFree) == 128, "deallocator");

static _Alignas(8) BYTE wire[32];
static const BYTE scalar[] = {0x2c, 0xb8, 0x29, 0, 8, 0}; // INT3264 and ULONG capacity
static const BYTE array[] = {
    0x2c, 0x5c, 0x27, 0, 8, 0,   1, 0, // /robust, USHORT capacity
    0x1d, 3,    8,    0, 8, 0x5b       // LONG[2]
};
static __typeof__(&NdrOleFree) release;
static void *expected;
static unsigned releases, errors;
static void WINAPI free_value(void *p) {
    if (p != expected || releases) {
        ++errors;
        return;
    }
    release(p);
    ++releases;
}

int main(void) {
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);
    BIND(NdrClientInitializeNew);
    BIND(NdrByteCountPointerBufferSize);
    BIND(NdrByteCountPointerMarshall);
    BIND(NdrByteCountPointerUnmarshall);
    BIND(NdrByteCountPointerFree);
    BIND(NdrOleAllocate);
    BIND(NdrOleFree);
    release = p_NdrOleFree;
    MIDL_STUB_DESC desc = {0};
    desc.pfnAllocate = p_NdrOleAllocate;
    desc.pfnFree = free_value;
    for (int robust = 0; robust != 2; ++robust) {
        const BYTE *type = robust ? array : scalar;
        const unsigned count = robust ? 8 : 4;
        const uint64_t value = UINT64_C(0x0102030480000011);
        RPC_MESSAGE message = {0};
        MIDL_STUB_MESSAGE stub = {0};
        p_NdrClientInitializeNew(&message, &stub, &desc, 0);
        BYTE arguments[20] = {0};
        DWORD capacity = 8;
        memcpy(arguments + 9, &capacity, sizeof(capacity));
        stub.StackTop = arguments + 1;
        stub.CorrDespIncrement = robust ? 2 : 0;
        stub.IsClient = 0;
        stub.BufferStart = wire;
        stub.Buffer = wire + 1;
        stub.BufferEnd = wire + sizeof(wire);
        stub.BufferLength = 1;
        memset(wire, 0xa5, sizeof(wire));
        expected = p_NdrOleAllocate(8);
        CHECK(expected);
        releases = 0;
        memcpy(expected, &value, 8);
        p_NdrByteCountPointerBufferSize(&stub, expected, type);
        CHECK(stub.BufferLength == count + 4);
        CHECK(!p_NdrByteCountPointerMarshall(&stub, expected, type));
        CHECK(stub.Buffer == wire + count + 4);
        CHECK(wire[0] == 0xa5 && wire[count + 4] == 0xa5);
        CHECK(!memcmp(wire + 1, "\0\0\0", 3) && !memcmp(wire + 4, &value, count));
        p_NdrByteCountPointerFree(&stub, expected, type);
        CHECK(!errors && releases == 1);
        stub.IsClient = 1;
        stub.Buffer = wire + 1;
        BYTE bytes[10];
        memset(bytes, 0xcc, sizeof(bytes));
        BYTE *slot = bytes + 1;
        CHECK(!p_NdrByteCountPointerUnmarshall(&stub, &slot, type, 0));
        CHECK(slot == bytes + 1 && !stub.pMemoryList && stub.Buffer == wire + count + 4);
        CHECK(bytes[0] == 0xcc && bytes[9] == 0xcc);
        uint64_t result;
        memcpy(&result, slot, 8);
        CHECK(result == (robust ? value : UINT64_C(0xffffffff80000011)));
        p_NdrByteCountPointerFree(&stub, slot, type);
        CHECK(!errors && releases == 1);
    }
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_bytecount");
    return 0;
}
