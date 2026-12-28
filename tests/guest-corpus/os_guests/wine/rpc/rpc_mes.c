/* x64 guest. Exercise callable MES exports, including the fifth Win64
 * stack argument, dynamic replacement and reentry into guest callbacks.
 * Wire format per MS-RPCE 2.2.6.1, 2.2.6.2 and 2.2.6.3. */
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <midles.h>

#define GET(fn)                                                                \
    __typeof__(&fn) p##fn = (__typeof__(&fn))(void *)GetProcAddress(dll, #fn); \
    CHECK(p##fn)

static int allocs, frees, bad_free;
static void *__RPC_USER allocate_object(size_t size) {
    ++allocs;
    return HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, size);
}
static void __RPC_USER release_object(void *block) {
    if (block && HeapFree(GetProcessHeap(), 0, block))
        ++frees;
    else
        ++bad_free;
}

typedef struct {
    uint64_t wire[6];
    unsigned used, allocs, writes, reads, bad;
} Stream;

static void __RPC_USER alloc_block(void *state, char **block, unsigned *size) {
    Stream *s = state;
    ++s->allocs;
    if (*size > sizeof(s->wire) - s->used) {
        s->bad = 1;
        *size = 0;
        return;
    }
    *block = (char *)s->wire + s->used;
}
static void __RPC_USER write_block(void *state, char *block, unsigned size) {
    Stream *s = state;
    ++s->writes;
    if (block != (char *)s->wire + s->used || size > sizeof(s->wire) - s->used)
        s->bad = 1;
    else
        s->used += size;
}
static void __RPC_USER read_block(void *state, char **block, unsigned *size) {
    Stream *s = state;
    if (++s->reads != 1 || *size > s->used) {
        s->bad = 1;
        *size = 0;
        return;
    }
    *block = (char *)s->wire;
    *size = s->used; /* contiguous bytes span both records */
}

/* Fixed-size conversion and user marshal MIDL routine tables. */
static ULONG xmit_word;
static int converted[4], marshalled[4], bad_custom;
static __typeof__(&NdrGetUserMarshalInfo) user_info;
static void __RPC_API to_wire(PMIDL_STUB_MESSAGE stub) {
    ++converted[0];
    xmit_word = (ULONG)(*(uint64_t *)stub->pPresentedType >> 32);
    stub->pTransmitType = (unsigned char *)&xmit_word;
}
static void __RPC_API from_wire(PMIDL_STUB_MESSAGE stub) {
    ++converted[1];
    *(uint64_t *)stub->pPresentedType = (uint64_t)*(ULONG *)stub->pTransmitType << 32;
}
static void __RPC_API free_wire(PMIDL_STUB_MESSAGE stub) {
    ++converted[2];
    if (stub->pTransmitType != (unsigned char *)&xmit_word)
        ++bad_custom;
    xmit_word = 0;
}
static void __RPC_API free_presented(PMIDL_STUB_MESSAGE stub) {
    ++converted[3];
    *(uint64_t *)stub->pPresentedType = 0;
}
static ULONG __RPC_API custom_size(ULONG *flags, ULONG start, void *value) {
    (void)flags;
    (void)value;
    ++marshalled[0];
    return start + 4;
}
static void verify_info(ULONG *flags, unsigned char *wire, unsigned type) {
    NDR_USER_MARSHAL_INFO info = {0};
    USER_MARSHAL_CB *cb = (USER_MARSHAL_CB *)flags;
    if (!cb || cb->CBType != type || user_info(flags, 1, &info) || info.InformationLevel != 1 ||
        info.Level1.Buffer != wire || info.Level1.BufferSize != (wire ? 8u : 0u) ||
        info.Level1.pfnAllocate != allocate_object || info.Level1.pfnFree != release_object)
        ++bad_custom;
}
static unsigned char *__RPC_API custom_write(ULONG *flags, unsigned char *wire, void *value) {
    ++marshalled[1];
    verify_info(flags, wire, USER_MARSHAL_CB_MARSHALL);
    *(ULONG *)wire = (ULONG)(*(uint64_t *)value >> 32);
    return wire + 4;
}
static unsigned char *__RPC_API custom_read(ULONG *flags, unsigned char *wire, void *value) {
    ++marshalled[2];
    verify_info(flags, wire, USER_MARSHAL_CB_UNMARSHALL);
    *(uint64_t *)value = (uint64_t)*(ULONG *)wire << 32;
    return wire + 4;
}
static void __RPC_API custom_free(ULONG *flags, void *value) {
    ++marshalled[3];
    verify_info(flags, NULL, USER_MARSHAL_CB_FREE);
    *(uint64_t *)value = 0;
}

int main(void) {
    HMODULE dll = LoadLibraryA("rpcrt4.dll");
    CHECK(dll);
    GET(MesEncodeFixedBufferHandleCreate);
    GET(MesEncodeDynBufferHandleCreate);
    GET(MesDecodeBufferHandleCreate);
    GET(MesEncodeIncrementalHandleCreate);
    GET(MesIncrementalHandleReset);
    GET(MesHandleFree);
    GET(MesBufferHandleReset);
    GET(MesInqProcEncodingId);
    GET(NdrMesSimpleTypeAlignSize);
    GET(NdrMesSimpleTypeEncode);
    GET(NdrMesSimpleTypeDecode);
    GET(NdrMesTypeAlignSize);
    GET(NdrMesTypeEncode);
    GET(NdrMesTypeDecode);
    GET(NdrMesTypeAlignSize2);
    GET(NdrMesTypeEncode2);
    GET(NdrMesTypeDecode2);
    GET(NdrMesTypeFree2);

    MIDL_TYPE_PICKLING_INFO info = {0x33205054, 3, {0, 0, 0}};
    MIDL_STUB_DESC desc = {0};
    desc.pfnAllocate = allocate_object;
    desc.pfnFree = release_object;
    desc.Version = 0x50002;
    desc.fCheckBounds = 1;
    unsigned char pair_fmt[] = {0x15, 3, 8, 0, 8, 9, 0x5c, 0x5b};
    unsigned char ptr_fmt[] = {0x12, 8, 8, 0x5c};
    desc.pFormatTypes = pair_fmt;
    handle_t h = NULL;
    ULONG n = 0;
    uint64_t wire[5] = {0};
    const uint64_t header = UINT64_C(0xcccccccc00081001);
    uint64_t pair = UINT64_C(0x7856341201020304), result = 0;
    uint16_t number = 0x5a4d, decoded = 0;
    CHECK(!pMesEncodeFixedBufferHandleCreate((char *)wire, sizeof(wire), &n, &h));
    CHECK(pNdrMesTypeAlignSize(h, &desc, pair_fmt, &pair) == 24);
    pNdrMesTypeEncode(h, &desc, pair_fmt, &pair);
    CHECK(n == 24 && wire[0] == header && wire[1] == 8 && wire[2] == pair);
    CHECK(pNdrMesSimpleTypeAlignSize(h) == 8);
    pNdrMesSimpleTypeEncode(h, &desc, &number, sizeof(number));
    CHECK(n == 32 && wire[3] == number);
    CHECK(!pMesHandleFree(h));
    CHECK(!pMesDecodeBufferHandleCreate((char *)wire, n, &h));
    pNdrMesTypeDecode(h, &desc, pair_fmt, &result);
    pNdrMesSimpleTypeDecode(h, &decoded, sizeof(decoded));
    CHECK(result == pair && decoded == number);
    CHECK(!pMesHandleFree(h));

    Stream s = {0};
    CHECK(!pMesEncodeIncrementalHandleCreate(&s, alloc_block, write_block, &h));
    CHECK(pNdrMesSimpleTypeAlignSize(h) == 16);
    pNdrMesSimpleTypeEncode(h, &desc, &number, sizeof(number));
    pNdrMesTypeEncode2(h, &info, &desc, pair_fmt, &pair);
    CHECK(!s.bad && s.used == 32 && s.allocs == 2 && s.writes == 2);
    CHECK(s.wire[0] == header && s.wire[1] == number && s.wire[2] == 8 && s.wire[3] == pair);
    CHECK(!pMesIncrementalHandleReset(h, NULL, NULL, NULL, read_block, MES_DECODE));
    RPC_SYNTAX_IDENTIFIER id = {0};
    ULONG procedure = 0;
    CHECK(pMesInqProcEncodingId(h, &id, &procedure) == RPC_X_INVALID_ES_ACTION);
    result = 0;
    decoded = 0;
    pNdrMesSimpleTypeDecode(h, &decoded, sizeof(decoded));
    pNdrMesTypeDecode2(h, &info, &desc, pair_fmt, &result);
    CHECK(decoded == number && result == pair && s.reads == 1 && !s.bad);
    CHECK(!pMesHandleFree(h));

    desc.pFormatTypes = ptr_fmt;
    uint32_t value = 0x13579bdf, *slot = &value;
    char *output = NULL;
    CHECK(!pMesEncodeDynBufferHandleCreate(&output, &n, &h));
    CHECK(pNdrMesTypeAlignSize2(h, &info, &desc, ptr_fmt, &slot) == 24);
    pNdrMesTypeEncode2(h, &info, &desc, ptr_fmt, &slot);
    CHECK(output && n == 24 && allocs == 1 && !frees);
    slot = NULL;
    pNdrMesTypeEncode2(h, &info, &desc, ptr_fmt, &slot);
    CHECK(output && n == 40 && allocs == 2 && frees == 1);
    char *other = NULL;
    ULONG other_size = 0;
    CHECK(!pMesBufferHandleReset(h, MES_DYNAMIC_BUFFER_HANDLE, MES_ENCODE, &other, 0, &other_size));
    pNdrMesSimpleTypeEncode(h, &desc, &number, sizeof(number));
    CHECK(other && other != output && other_size == 16 && allocs == 3 && frees == 1);
    CHECK(!pMesBufferHandleReset(h, MES_FIXED_BUFFER_HANDLE, MES_DECODE, &output, n, NULL));
    CHECK(frees == 1);
    pNdrMesTypeDecode2(h, &info, &desc, ptr_fmt, &slot);
    CHECK(slot && *slot == value && allocs == 4);
    pNdrMesTypeFree2(h, &info, &desc, ptr_fmt, &slot);
    CHECK(frees == 2);
    slot = NULL;
    pNdrMesTypeDecode2(h, &info, &desc, ptr_fmt, &slot);
    CHECK(!slot && allocs == 4);
    CHECK(!pMesHandleFree(h));
    CHECK(frees == 2 && ((uint64_t *)other)[1] == number);
    release_object(other);
    release_object(output);
    CHECK(!bad_free && allocs == frees);
    const unsigned char proc_header[56] = {
        1, 1, 0xcc, 0xcc, 4,    0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11, 0x9f, 0xe8,
        8, 0, 0x2b, 0x10, 0x48, 0x60, 2,    0,    0,    0,    1,    2,    3,    4,
        5, 6, 7,    8,    9,    10,   11,   12,   13,   14,   15,   16,   3,    0,
        4, 0, 37,   0,    0,    0,    1,    0,    0,    0,    8,    0,    0,    0};
    uint64_t proc_data[8] = {0};
    memcpy(proc_data, proc_header, sizeof(proc_header));
    CHECK(!pMesDecodeBufferHandleCreate((char *)proc_data, sizeof(proc_data), &h));
    CHECK(!pMesInqProcEncodingId(h, &id, &procedure));
    CHECK(procedure == 37 && !memcmp(&id, proc_header + 24, 20));
    CHECK(!pMesInqProcEncodingId(h, &id, &procedure));
    CHECK(!pMesHandleFree(h));
    GET(NdrGetUserMarshalInfo);
    user_info = pNdrGetUserMarshalInfo;
    XMIT_ROUTINE_QUINTUPLE convert = {to_wire, from_wire, free_wire, free_presented};
    USER_MARSHAL_ROUTINE_QUADRUPLE custom = {custom_size, custom_write, custom_read, custom_free};
    desc.aXmitQuintuple = &convert;
    desc.aUserMarshalQuadruple = &custom;
    unsigned char xmit_fmt[] = {0x2d, 3, 0, 0, 8, 0, 4, 0, 2, 0, 9, 0x5c};
    unsigned char user_fmt[] = {0xb4, 3, 0, 0, 8, 0, 4, 0, 2, 0, 9, 0x5c};
    uint64_t xmit = UINT64_C(0x1122334400000000), user = UINT64_C(0x5566778800000000);
    CHECK(!pMesEncodeFixedBufferHandleCreate((char *)wire, sizeof(wire), &n, &h));
    CHECK(pNdrMesTypeAlignSize2(h, &info, &desc, xmit_fmt, &xmit) == 24);
    pNdrMesTypeEncode2(h, &info, &desc, xmit_fmt, &xmit);
    CHECK(pNdrMesTypeAlignSize2(h, &info, &desc, user_fmt, &user) == 16);
    pNdrMesTypeEncode2(h, &info, &desc, user_fmt, &user);
    CHECK(n == 40 && wire[0] == header && wire[1] == 8 && wire[2] == 0x11223344);
    CHECK(wire[3] == 8 && wire[4] == 0x55667788 && !bad_custom);
    CHECK(!pMesHandleFree(h));
    CHECK(!pMesDecodeBufferHandleCreate((char *)wire, n, &h));
    xmit = user = 0;
    pNdrMesTypeDecode2(h, &info, &desc, xmit_fmt, &xmit);
    pNdrMesTypeDecode2(h, &info, &desc, user_fmt, &user);
    CHECK(xmit == UINT64_C(0x1122334400000000) && user == UINT64_C(0x5566778800000000));
    pNdrMesTypeFree2(h, &info, &desc, xmit_fmt, &xmit);
    pNdrMesTypeFree2(h, &info, &desc, user_fmt, &user);
    CHECK(!xmit && !user && !bad_custom);
    for (int i = 0; i < 4; ++i)
        CHECK(converted[i] == 1 && marshalled[i] == (i != 0));
    CHECK(!pMesHandleFree(h));
    /* Imported allocators are synthetic PE addresses, not guest callbacks. */
    GET(RpcSmEnableAllocate);
    GET(RpcSmDisableAllocate);
    GET(RpcSmSetClientAllocFree);
    GET(RpcSsAllocate);
    GET(RpcSsFree);
    GET(NdrOleAllocate);
    GET(NdrOleFree);
    GET(NdrRpcSmClientAllocate);
    GET(NdrRpcSmClientFree);
    desc.pfnAllocate = pNdrRpcSmClientAllocate;
    desc.pfnFree = pNdrRpcSmClientFree;
    output = NULL;
    CHECK(!pRpcSmEnableAllocate());
    CHECK(!pMesEncodeDynBufferHandleCreate(&output, &n, &h));
    pNdrMesSimpleTypeEncode(h, &desc, &pair, 8);
    CHECK(output && n == 16 && ((uint64_t *)output)[1] == pair);
    CHECK(!pRpcSmSetClientAllocFree(pNdrOleAllocate, pNdrOleFree));
    pNdrMesSimpleTypeEncode(h, &desc, &number, 2);
    CHECK(output && n == 24 && ((uint64_t *)output)[2] == number);
    CHECK(!pRpcSmSetClientAllocFree(pRpcSsAllocate, pRpcSsFree));
    pNdrMesSimpleTypeEncode(h, &desc, &value, 4);
    CHECK(!pMesHandleFree(h));
    CHECK(output && n == 32 && ((uint64_t *)output)[3] == value);
    pRpcSsFree(output);
    CHECK(!pRpcSmDisableAllocate());
    puts("PASS rpc_mes");
    return 0;
}
