/* Local x64 NDR32 arrays with deferred references. The parameter and
   type descriptions follow the pinned WIDL -Os and -Oi output for an
   original pointer/record array IDL. */
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <midles.h>

typedef struct {
    USHORT tag;
    BYTE pad[6];
    ULONG *number;
    WCHAR *text;
} Pair;
_Static_assert(sizeof(Pair) == 24, "Win64 inline pointer record");

static int exercise(void) {
    HMODULE dll = LoadLibraryW(L"rpcrt4.dll");
    CHECK(dll);
#define RESOLVE(name)                                                \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p_##name)
    RESOLVE(NdrClientInitializeNew);
    RESOLVE(NdrOleAllocate);
    RESOLVE(NdrOleFree);
    RESOLVE(NdrComplexArrayBufferSize);
    RESOLVE(NdrComplexArrayMarshall);
    RESOLVE(NdrComplexArrayMemorySize);
    RESOLVE(NdrComplexArrayUnmarshall);
    RESOLVE(NdrComplexArrayFree);
    RESOLVE(NdrClearOutParameters);
    RESOLVE(NdrMesTypeAlignSize2);
    RESOLVE(NdrMesTypeEncode2);
    RESOLVE(NdrMesTypeDecode2);
    RESOLVE(NdrMesTypeFree2);
    RESOLVE(MesEncodeFixedBufferHandleCreate);
    RESOLVE(MesDecodeBufferHandleCreate);
    RESOLVE(MesHandleFree);
#undef RESOLVE

    BYTE types[] = {0x1a, 3,    24,   0,    0,    0,    8,    0,    6,    0x42, 0x36, 0x36, 0x5c, 0x5b,
                    0x12, 8,    8,    0x5c, 0x12, 8,    0x25, 0x5c, 0x21, 3,    2,    0,    0xff, 0xff,
                    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x4c, 0,    0xdc, 0xff, 0x5c, 0x5b};
    BYTE *format = types + 22;
    MIDL_STUB_DESC desc = {0};
    desc.pfnAllocate = p_NdrOleAllocate;
    desc.pfnFree = p_NdrOleFree;
    desc.Version = 0x50002;
    desc.fCheckBounds = 1;
    desc.pFormatTypes = types;
    MIDL_STUB_MESSAGE stub = {0};
    RPC_MESSAGE rpc = {0};
    p_NdrClientInitializeNew(&rpc, &stub, &desc, 0);
    ULONG value = 0x12345678;
    WCHAR first[] = {0x41, 0x42, 0}, second[] = {0x20ac, 0};
    Pair input[] = {{0x1234, {1, 2, 3, 4, 5, 6}, &value, first},
                    {0xbeef, {7, 8, 9, 10, 11, 12}, NULL, second}};
    p_NdrComplexArrayBufferSize(&stub, (BYTE *)input, format);
    CHECK(stub.BufferLength == 64 && stub.MaxCount == 2 && stub.ActualCount == 2);
    _Alignas(8) ULONG wire[17];
    memset(wire, 0x5a, sizeof(wire));
    stub.BufferStart = stub.Buffer = (BYTE *)wire;
    stub.BufferEnd = (BYTE *)wire + 64;
    CHECK(!p_NdrComplexArrayMarshall(&stub, (BYTE *)input, format));
    const ULONG expected[] = {0x1234, 0x20000,    0x20004, 0xbeef, 0, 0x20008, 0x12345678, 3,         0,
                              3,      0x00420041, 0,       2,      0, 2,       0x20ac,     0x5a5a5a5a};
    CHECK(!memcmp(wire, expected, sizeof(expected)));
    CHECK(stub.Buffer == stub.BufferEnd && stub.UniquePtrCount == 3);
    stub.Buffer = stub.BufferStart;
    CHECK(p_NdrComplexArrayMemorySize(&stub, format) == sizeof(input));
    CHECK(stub.Buffer == stub.BufferEnd);
    stub.Buffer = stub.BufferStart;
    Pair out[2] = {0};
    BYTE *destination = (BYTE *)out;
    CHECK(!p_NdrComplexArrayUnmarshall(&stub, &destination, format, 0));
    CHECK(destination == (BYTE *)out && stub.Buffer == stub.BufferEnd);
    CHECK(out[0].tag == 0x1234 && out[1].tag == 0xbeef && !out[1].number);
    CHECK(out[0].number && out[0].number != &wire[6] && *out[0].number == value);
    CHECK(out[0].text && !memcmp(out[0].text, first, sizeof(first)));
    CHECK(out[1].text && !memcmp(out[1].text, second, sizeof(second)));
    p_NdrComplexArrayFree(&stub, destination, format);
    memset(out, 0, sizeof(out));
    memset(&stub, 0, sizeof(stub));
    stub.Buffer = stub.BufferStart = (BYTE *)wire;
    stub.BufferLength = 64;
    CHECK(!p_NdrComplexArrayUnmarshall(&stub, &destination, format, 0));
    CHECK(out[0].number == &wire[6] && out[0].text == (WCHAR *)&wire[10]);
    CHECK(out[1].text == (WCHAR *)&wire[15] && !out[1].number);
    p_NdrClearOutParameters(&stub, format, destination);
    CHECK(!out[0].tag && !out[0].number && !out[0].text && !out[1].text);
    CHECK(!memcmp(wire, expected, sizeof(expected)));

    BYTE robust[] = {0x21, 3,    3,    0, 0xff, 0xff, 0xff, 0xff, 0,    0,    0xff,
                     0xff, 0xff, 0xff, 0, 0,    0x12, 8,    8,    0x5c, 0x5c, 0x5b};
    desc.pFormatTypes = robust;
    MIDL_TYPE_PICKLING_INFO info = {0x33205054, 3, {0, 0, 0}};
    ULONG *numbers[] = {&value, NULL, &value};
    ULONG *restored[3] = {0};
    unsigned long count = 0;
    handle_t handle = NULL;
    CHECK(!p_MesEncodeFixedBufferHandleCreate((char *)wire, 40, &count, &handle));
    CHECK(p_NdrMesTypeAlignSize2(handle, &info, &desc, robust, numbers) == 40);
    p_NdrMesTypeEncode2(handle, &info, &desc, robust, numbers);
    CHECK(count == 40 && wire[2] == 24);
    CHECK(wire[4] == 0x20000 && !wire[5] && wire[6] == 0x20004);
    CHECK(wire[7] == value && wire[8] == value && !wire[9]);
    CHECK(!p_MesHandleFree(handle));
    CHECK(!p_MesDecodeBufferHandleCreate((char *)wire, count, &handle));
    p_NdrMesTypeDecode2(handle, &info, &desc, robust, restored);
    CHECK(restored[0] && !restored[1] && restored[2] && restored[0] != restored[2]);
    CHECK(*restored[0] == value && *restored[2] == value);
    p_NdrMesTypeFree2(handle, &info, &desc, robust, restored);
    CHECK(!p_MesHandleFree(handle));
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(exercise() == 0);
    puts("PASS rpc_arrays");
    return 0;
}
