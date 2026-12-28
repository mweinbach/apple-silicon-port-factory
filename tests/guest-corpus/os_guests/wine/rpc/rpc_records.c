/* Exercise Win64 pointer records and byte-order conversion in the stream decoder. */
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <midles.h>

typedef struct {
    ULONG value, padding;
    ULONG *first;
    BYTE *second;
} Record;

_Static_assert(sizeof(Record) == 24, "Win64 pointer record");

static int exercise(void) {
    HMODULE dll = LoadLibraryW(L"rpcrt4.dll");
    CHECK(dll);
#define RESOLVE(name)                                                \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p_##name)
    RESOLVE(NdrClientInitializeNew);
    RESOLVE(NdrOleAllocate);
    RESOLVE(NdrOleFree);
    RESOLVE(NdrPointerBufferSize);
    RESOLVE(NdrPointerMarshall);
    RESOLVE(NdrPointerMemorySize);
    RESOLVE(NdrPointerUnmarshall);
    RESOLVE(NdrPointerFree);
    RESOLVE(NdrComplexStructUnmarshall);
    RESOLVE(NdrClearOutParameters);
    RESOLVE(MesDecodeBufferHandleCreate);
    RESOLVE(NdrMesSimpleTypeDecode);
    RESOLVE(NdrMesTypeDecode2);
    RESOLVE(NdrMesTypeDecode);
    RESOLVE(MesHandleFree);
#undef RESOLVE

    BYTE format[] = {0x12, 0,    2,    0,    0x1a, 3,    24, 0, 0,    0,    8, 0, 8,
                     0x39, 0x36, 0x36, 0x5c, 0x5b, 0x12, 8,  8, 0x5c, 0x12, 8, 2, 0x5c};
    MIDL_STUB_DESC desc = {0};
    desc.pfnAllocate = p_NdrOleAllocate;
    desc.pfnFree = p_NdrOleFree;
    desc.Version = 0x50002;
    desc.fCheckBounds = 1;
    desc.pFormatTypes = format;
    MIDL_STUB_MESSAGE stub = {0};
    RPC_MESSAGE msg = {0};
    p_NdrClientInitializeNew(&msg, &stub, &desc, 0);
    ULONG first = 0xa1b2c3d4;
    BYTE second = 0x81;
    Record input = {0x11223344, 0xfefefefe, &first, &second};
    ULONG wire[6];
    memset(wire, 0x75, sizeof(wire));
    p_NdrPointerBufferSize(&stub, (BYTE *)&input, format);
    CHECK(stub.BufferLength == 21);
    stub.Buffer = stub.BufferStart = (BYTE *)wire;
    stub.BufferEnd = (BYTE *)wire + 21;
    CHECK(!p_NdrPointerMarshall(&stub, (BYTE *)&input, format));
    CHECK(stub.Buffer == stub.BufferEnd && stub.UniquePtrCount == 3);
    CHECK(wire[0] == 0x20000 && wire[1] == input.value && wire[2] == 0x20004);
    CHECK(wire[3] == 0x20008 && wire[4] == first && wire[5] == 0x75757581);
    stub.Buffer = stub.BufferStart;
    CHECK(p_NdrPointerMemorySize(&stub, format) == 29);
    CHECK(stub.Buffer == stub.BufferEnd && stub.MemorySize == 29);
    stub.Buffer = stub.BufferStart;
    BYTE *result = NULL;
    CHECK(!p_NdrPointerUnmarshall(&stub, &result, format, 0));
    CHECK(result && stub.Buffer == stub.BufferEnd);
    Record *owned = (Record *)result;
    CHECK(owned->value == input.value && !owned->padding);
    CHECK(owned->first && owned->first != &wire[4] && *owned->first == first);
    CHECK(owned->second && owned->second != (BYTE *)&wire[5] && *owned->second == second);
    p_NdrPointerFree(&stub, result, format);

    memset(&stub, 0, sizeof(stub));
    stub.BufferStart = (BYTE *)wire;
    stub.Buffer = (BYTE *)&wire[1];
    stub.BufferEnd = (BYTE *)wire + 21;
    Record borrowed = {0};
    result = (BYTE *)&borrowed;
    CHECK(!p_NdrComplexStructUnmarshall(&stub, &result, format + 4, 0));
    CHECK(result == (BYTE *)&borrowed && borrowed.value == input.value && !borrowed.padding);
    CHECK(borrowed.first == &wire[4] && borrowed.second == (BYTE *)&wire[5]);
    p_NdrClearOutParameters(&stub, format + 4, result);
    CHECK(!borrowed.first && !borrowed.second && !borrowed.value && !borrowed.padding);
    CHECK(wire[4] == first && wire[5] == 0x75757581);

    uint64_t stream[] = {UINT64_C(0xcccccccc00080001), UINT64_C(0x0605040302013412),
                         UINT64_C(0x0403020108000000), UINT64_C(0xefbeadde44332211),
                         UINT64_C(0x0807060510000000), UINT64_C(0xdcfe020103000000),
                         UINT64_C(0xf6f5f4f3f2f1bc7a)};
    uint64_t saved[7];
    memcpy(saved, stream, sizeof(stream));
    BYTE pair[] = {0x15, 3, 8, 0, 8, 9, 0x5c, 0x5b};
    BYTE array[] = {0x1b, 1, 2, 0, 0x40, 0, 3, 0, 6, 0x5b};
    MIDL_TYPE_PICKLING_INFO info = {0x33205054, 3, {0, 0, 0}};
    handle_t handle = NULL;
    CHECK(!p_MesDecodeBufferHandleCreate((char *)stream, sizeof(stream), &handle));
    BYTE output[10];
    memset(output, 0xa5, sizeof(output));
    p_NdrMesSimpleTypeDecode(handle, output + 1, 2);
    CHECK(output[0] == 0xa5 && output[1] == 0x34 && output[2] == 0x12 && output[3] == 0xa5);
    const BYTE pair_expected[] = {0xa5, 0x44, 0x33, 0x22, 0x11, 0xef, 0xbe, 0xad, 0xde, 0xa5};
    desc.pFormatTypes = pair;
    p_NdrMesTypeDecode2(handle, &info, &desc, pair, output + 1);
    CHECK(!memcmp(output, pair_expected, sizeof(output)));
    memset(output, 0xa5, sizeof(output));
    const BYTE array_expected[] = {0xa5, 2, 1, 0xdc, 0xfe, 0xbc, 0x7a, 0xa5, 0xa5, 0xa5};
    desc.pFormatTypes = array;
    p_NdrMesTypeDecode(handle, &desc, array, output + 1);
    CHECK(!memcmp(output, array_expected, sizeof(output)));
    CHECK(!memcmp(saved, stream, sizeof(saved)));
    CHECK(!p_MesHandleFree(handle));
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(exercise() == 0);
    puts("PASS rpc_records");
    return 0;
}
