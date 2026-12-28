/* Local NDR32 procedure pickling. The Win64 header, old-style parameter
   descriptors and type table were checked against pinned WIDL using an
   original PairPacket / ScalarPacket / TextPacket / FloatPacket IDL. */
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcdcep.h>
#include <rpcndr.h>
#include <midles.h>

_Static_assert(sizeof(RPC_CLIENT_INTERFACE) == 96, "Win64 client metadata");
_Static_assert(sizeof(RPC_SYNTAX_IDENTIFIER) == 20, "interface identifier");

typedef struct {
    uint64_t words[34];
    unsigned bytes, read, allocs, writes, reads, errors;
} Stream;

static void __RPC_API alloc_chunk(void *arg, char **out, unsigned *size) {
    Stream *s = arg;
    if (*size > sizeof(s->words) - s->bytes) {
        ++s->errors;
        *size = 0;
        *out = NULL;
        return;
    }
    *out = (char *)s->words + s->bytes;
    ++s->allocs;
}
static void __RPC_API write_chunk(void *arg, char *data, unsigned size) {
    Stream *s = arg;
    if (data != (char *)s->words + s->bytes || size > sizeof(s->words) - s->bytes)
        ++s->errors;
    else
        s->bytes += size;
    ++s->writes;
}
static void __RPC_API read_chunk(void *arg, char **out, unsigned *size) {
    Stream *s = arg;
    if (*size > s->bytes - s->read) {
        ++s->errors;
        *size = 0;
        *out = NULL;
        return;
    }
    *out = (char *)s->words + s->read;
    s->read += *size;
    ++s->reads;
}

static int exercise(void) {
    HMODULE dll = LoadLibraryW(L"rpcrt4.dll");
    CHECK(dll);
#define RESOLVE(name)                                                \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p_##name)
    RESOLVE(NdrOleAllocate);
    RESOLVE(NdrOleFree);
    RESOLVE(MesEncodeFixedBufferHandleCreate);
    RESOLVE(MesDecodeBufferHandleCreate);
    RESOLVE(MesEncodeIncrementalHandleCreate);
    RESOLVE(MesIncrementalHandleReset);
    RESOLVE(MesInqProcEncodingId);
    RESOLVE(NdrMesProcEncodeDecode);
    RESOLVE(MesHandleFree);
#undef RESOLVE

    const RPC_SYNTAX_IDENTIFIER syntax = {
        {0x8a885d04, 0x1ceb, 0x11c9, {0x9f, 0xe8, 8, 0, 0x2b, 0x10, 0x48, 0x60}}, {2, 0}};
    const RPC_SYNTAX_IDENTIFIER identity = {
        {0x6b6087b6, 0x9b73, 0x4995, {0xbc, 0xeb, 0x85, 0x8b, 0x97, 0x8c, 0x4f, 0x77}}, {1, 3}};
    RPC_CLIENT_INTERFACE client = {0};
    client.Length = sizeof(client);
    client.InterfaceId = identity;
    client.TransferSyntax = syntax;
    BYTE types[] = {0,    0,    0x11, 8,    8,    0x5c, 0x15, 3,    8, 0,    8,    8,    0x5c, 0x5b, 0x11,
                    0,    0xf6, 0xff, 0x11, 8,    6,    0x5c, 0x11, 8, 7,    0x5c, 0x11, 12,   8,    0x5c,
                    0x11, 12,   9,    0x5c, 0x1d, 1,    8,    0,    5, 0x5b, 0x11, 8,    12,   0x5c};
    BYTE pair[] = {0x32, 0x48, 0, 0,  0, 0,    0, 0,  32, 0,    0x50, 1,  2,
                   0,    0x50, 1, 14, 0, 0x50, 1, 18, 0,  0x50, 1,    22, 0};
    BYTE scalar[] = {0x32, 0x48, 0, 0, 0, 0, 1, 0, 32, 0, 0x4e, 8, 0x51, 1, 26, 0, 0x4e, 8, 0x51, 1, 30, 0};
    BYTE text[] = {0x32, 0x48, 0, 0, 0, 0, 2, 0, 8, 0, 0x50, 1, 34, 0};
    BYTE ratio[] = {0x32, 0x48, 0, 0, 0, 0, 3, 0, 8, 0, 0x50, 1, 40, 0};
    BYTE *formats[] = {pair, scalar, text, ratio};
    MIDL_STUB_DESC desc = {0};
    desc.RpcInterfaceInformation = &client;
    desc.pfnAllocate = p_NdrOleAllocate;
    desc.pfnFree = p_NdrOleFree;
    desc.Version = 0x50002;
    desc.fCheckBounds = 1;
    desc.pFormatTypes = types;
    for (int incremental = 0; incremental <= 1; ++incremental) {
        Stream s = {0};
        handle_t handle = NULL;
        unsigned long size = 0;
        if (incremental)
            CHECK(!p_MesEncodeIncrementalHandleCreate(&s, alloc_chunk, write_chunk, &handle));
        else
            CHECK(!p_MesEncodeFixedBufferHandleCreate((char *)s.words, 264, &size, &handle));
        RPC_SYNTAX_IDENTIFIER id;
        ULONG number = 0xdeadbeef;
        CHECK(p_MesInqProcEncodingId(handle, &id, &number) == RPC_X_INVALID_ES_ACTION);
        BYTE record[18] = {0};
        BYTE expected[16];
        for (unsigned i = 0; i < sizeof(expected); ++i)
            record[i + 1] = expected[i] = (BYTE)(i + 1);
        uintptr_t a[] = {(uintptr_t)(record + 1), (uintptr_t)(record + 5), (uintptr_t)(record + 13),
                         (uintptr_t)(record + 15)};
        ULONG first = 0, second = 0;
        uintptr_t b[] = {UINT64_C(0xaaaabbbb11223344), (uintptr_t)&first, 0x55667788, (uintptr_t)&second};
        WCHAR words[] = {0x03a9, 0x20ac, 0x0042, 0};
        uintptr_t c[] = {(uintptr_t)words};
        uint64_t bits = UINT64_C(0x7ff8abcd12345678);
        uintptr_t d[] = {(uintptr_t)&bits};
        uintptr_t *stacks[] = {a, b, c, d};
        for (ULONG i = 0; i < 4; ++i) {
            p_NdrMesProcEncodeDecode(handle, &desc, formats[i], stacks[i]);
            CHECK(!p_MesInqProcEncodingId(handle, &id, &number));
            CHECK(number == i && !memcmp(&id, &identity, sizeof(id)));
            CHECK((incremental ? s.bytes : size) == 72 + i * 64);
        }
        CHECK(!s.errors && !s.words[33]);
        CHECK(!memcmp((BYTE *)s.words + 4, &syntax, 20));
        CHECK(!memcmp((BYTE *)s.words + 24, &identity, 20));
        CHECK(!memcmp((BYTE *)s.words + 56, expected, 16));
        CHECK(s.words[16] == UINT64_C(0x5566778811223344));
        CHECK(s.words[24] == UINT64_C(0x004220ac03a9));
        CHECK(s.words[32] == bits);
        Stream saved = s;
        if (incremental) {
            CHECK(s.allocs == 4 && s.writes == 4);
            CHECK(!p_MesIncrementalHandleReset(handle, NULL, NULL, NULL, read_chunk, MES_DECODE));
        } else {
            CHECK(!p_MesHandleFree(handle));
            CHECK(!p_MesDecodeBufferHandleCreate((char *)s.words, size, &handle));
        }
        memset(record, 0xca, sizeof(record));
        memset(words, 0, sizeof(words));
        b[0] = b[2] = bits = 0;
        for (ULONG i = 0; i < 4; ++i) {
            CHECK(!p_MesInqProcEncodingId(handle, &id, &number));
            CHECK(number == i && !memcmp(&id, &identity, sizeof(id)));
            CHECK(!p_MesInqProcEncodingId(handle, &id, &number) && number == i);
            p_NdrMesProcEncodeDecode(handle, &desc, formats[i], stacks[i]);
        }
        CHECK(!s.errors && !memcmp(saved.words, s.words, sizeof(s.words)));
        CHECK(!incremental || (s.reads == 12 && s.read == 264));
        CHECK(!memcmp(record + 1, expected, 16) && record[0] == 0xca && record[17] == 0xca);
        CHECK(first == 0x11223344 && second == 0x55667788);
        CHECK(words[0] == 0x03a9 && words[1] == 0x20ac && words[2] == 0x42 && !words[3]);
        CHECK(bits == UINT64_C(0x7ff8abcd12345678));
        CHECK(!p_MesHandleFree(handle));
    }
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(exercise() == 0);
    puts("PASS rpc_procedure");
    return 0;
}
