// NDR32 early and late correlation, plus reference-parameter cleanup.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <stddef.h>

_Static_assert(offsetof(MIDL_STUB_MESSAGE, StackTop) == 136, "stub stack");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, pCorrInfo) == 296, "correlation cache");
_Static_assert(offsetof(MIDL_STUB_MESSAGE, pfnFree) == 128, "allocator callback");

static int exercise(void) {
    HMODULE dll = LoadLibraryW(L"rpcrt4.dll");
    CHECK(dll);
#define RESOLVE(name)                                                \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p_##name)
    RESOLVE(NdrCorrelationInitialize);
    RESOLVE(NdrCorrelationPass);
    RESOLVE(NdrCorrelationFree);
    RESOLVE(NdrConformantArrayUnmarshall);
    RESOLVE(NdrConformantVaryingArrayUnmarshall);
    RESOLVE(NdrClearOutParameters);
    RESOLVE(NdrOleAllocate);
    RESOLVE(NdrOleFree);
    RESOLVE(NdrFixedArrayMarshall);
    RESOLVE(NdrFixedArrayUnmarshall);
    RESOLVE(RpcBindingFromStringBindingA);
    RESOLVE(RpcBindingFree);
    RESOLVE(NdrClientInitializeNew);
    RESOLVE(NdrGetBuffer);
    RESOLVE(NdrFreeBuffer);
#undef RESOLVE

    BYTE raw_cache[258];
    memset(raw_cache, 0xc3, sizeof(raw_cache));
    MIDL_STUB_MESSAGE stub;
    memset(&stub, 0, sizeof(stub));
    ULONG wire[] = {2, 17, 31};
    ULONG_PTR stack[] = {0, 0};
    BYTE late[] = {0x1b, 3, 4, 0, 0x29, 0, 0, 0, 0, 0, 9, 0x5b};
    stub.StackTop = (BYTE *)stack;
    stub.Buffer = stub.BufferStart = (BYTE *)wire;
    stub.BufferEnd = stub.Buffer + sizeof(wire);
    p_NdrCorrelationInitialize(&stub, raw_cache + 1, 256, 0);
    CHECK(stub.CorrDespIncrement == 2 && stub.fHasNewCorrDesc);
    BYTE *dst = NULL;
    CHECK(!p_NdrConformantArrayUnmarshall(&stub, &dst, late, 0));
    CHECK(dst == (BYTE *)&wire[1] && stub.Buffer == stub.BufferEnd);
    stack[0] = 2;
    p_NdrCorrelationPass(&stub);

    BYTE slice[] = {0x1c, 3, 4, 0, 0x29, 0, 0, 0, 1, 0, 0x29, 0x54, 8, 0, 0, 0, 9, 0x5b};
    ULONG partial[] = {3, 1, 2, 17, 31};
    ULONG actual = 0;
    ULONG result[] = {99, 98, 97, 96};
    dst = (BYTE *)result;
    stack[0] = 3;
    stack[1] = (ULONG_PTR)&actual;
    stub.Buffer = stub.BufferStart = (BYTE *)partial;
    stub.BufferEnd = stub.Buffer + sizeof(partial);
    CHECK(!p_NdrConformantVaryingArrayUnmarshall(&stub, &dst, slice, 0));
    CHECK(dst == (BYTE *)result && stub.Buffer == stub.BufferEnd);
    CHECK(result[0] == 99 && result[1] == 17 && result[2] == 31 && result[3] == 96);
    actual = 2;
    p_NdrCorrelationPass(&stub);
    p_NdrCorrelationFree(&stub);
    CHECK(raw_cache[0] == 0xc3 && raw_cache[257] == 0xc3);

    BYTE simple_ref[] = {0x11, 8, 0xb8, 0x5c};
    BYTE indirect[] = {0x11, 0x10, 2, 0, 0x12, 8, 9, 0x5b};
    BYTE saved[10];
    memset(saved, 0x77, sizeof(saved));
    p_NdrClearOutParameters(&stub, simple_ref, saved + 1);
    CHECK(saved[0] == 0x77 && saved[9] == 0x77);
    for (int i = 1; i < 9; i++)
        CHECK(!saved[i]);
    void *value = p_NdrOleAllocate(4);
    CHECK(value);
    memcpy(saved + 1, &value, sizeof(value));
    stub.pfnFree = p_NdrOleFree;
    p_NdrClearOutParameters(&stub, indirect, saved + 1);
    memcpy(&value, saved + 1, sizeof(value));
    CHECK(!value && saved[0] == 0x77 && saved[9] == 0x77);
    BYTE packed[] = {0x1a, 7, 16, 0, 0, 0, 0, 0, 8, 0x39, 0xb8, 0x5b};
    BYTE encapsulated[] = {0x2a, 0x88, 8, 0, 1, 0, 7, 0, 0, 0, 6, 0x80, 0xff, 0xff};
    BYTE data[18];
    for (int pass = 0; pass != 2; pass++) {
        memset(data, 0xa5, sizeof(data));
        p_NdrClearOutParameters(&stub, pass ? packed : encapsulated, data + 1);
        for (int i = 1; i <= 16; i++)
            CHECK(data[i] == 0);
        CHECK(data[0] == 0xa5 && data[17] == 0xa5);
    }

    BYTE embedded[] = {0x1d, 3, 16, 0, 0x4c, 0, 4, 0, 0x5c, 0x5b, 0x15, 3, 8, 0, 8, 6, 6, 0x5b};
    ULONG elements[] = {0x12345678, 0x11223344, 0xcafecafe, 0x41424344};
    RPC_BINDING_HANDLE binding = NULL;
    CHECK(p_RpcBindingFromStringBindingA((RPC_CSTR) "ncalrpc:[unused]", &binding) == RPC_S_OK);
    RPC_MESSAGE msg = {0};
    MIDL_STUB_DESC desc = {0};
    p_NdrClientInitializeNew(&msg, &stub, &desc, 0);
    BYTE *first = p_NdrGetBuffer(&stub, 16, binding);
    CHECK(first && msg.Buffer == first && stub.fBufferValid);
    stub.BufferStart = first + 1;
    stub.BufferEnd = first + 15;
    BYTE *next = p_NdrGetBuffer(&stub, 16, binding);
    CHECK(next && next == stub.Buffer && !stub.BufferStart && !stub.BufferEnd);
    CHECK(!p_NdrFixedArrayMarshall(&stub, (BYTE *)elements, embedded));
    CHECK(stub.Buffer == next + 16 && !memcmp(next, elements, 16));
    stub.Buffer = stub.BufferStart = next;
    stub.BufferEnd = next + 16;
    dst = data + 1;
    CHECK(!p_NdrFixedArrayUnmarshall(&stub, &dst, embedded, 0));
    CHECK(dst == data + 1 && !memcmp(dst, elements, 16));
    CHECK(data[0] == 0xa5 && data[17] == 0xa5);
    p_NdrFreeBuffer(&stub);
    CHECK(!stub.fBufferValid && !stub.BufferStart && !stub.BufferEnd);
    CHECK(stub.BufferLength == 16);
    p_NdrFreeBuffer(&stub);
    CHECK(p_RpcBindingFree(&binding) == RPC_S_OK && !binding);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(exercise() == 0);
    puts("PASS rpc_ndr_cleanup");
    return 0;
}
