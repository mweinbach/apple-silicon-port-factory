/* NDR32 local type streams with a Win64 structure and two deferred fields. */
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <midles.h>

typedef struct {
    ULONG tag, pad;
    ULONG *first;
    WCHAR *text;
} Record;
_Static_assert(sizeof(Record) == 24, "Win64 record");

static int exercise(void) {
    HMODULE dll = LoadLibraryW(L"rpcrt4.dll");
    CHECK(dll);
#define RESOLVE(name)                                                \
    __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p_##name)
    RESOLVE(NdrOleAllocate);
    RESOLVE(NdrOleFree);
    RESOLVE(NdrConvert2);
    RESOLVE(MesEncodeFixedBufferHandleCreate);
    RESOLVE(MesDecodeBufferHandleCreate);
    RESOLVE(NdrMesTypeAlignSize2);
    RESOLVE(NdrMesTypeEncode2);
    RESOLVE(NdrMesTypeDecode2);
    RESOLVE(NdrMesTypeFree2);
    RESOLVE(MesHandleFree);
#undef RESOLVE

    BYTE types[] = {0x12, 0,    2,    0, /* FC_UP root */
                    0x1a, 3,    24,   0,    0, 0, 8,    0,    8, 0x39, 0x36,
                    0x36, 0x5c, 0x5b, 0x12, 8, 8, 0x5c, 0x12, 8, 0x25, 0x5c};
    MIDL_STUB_DESC desc = {0};
    desc.pfnAllocate = p_NdrOleAllocate;
    desc.pfnFree = p_NdrOleFree;
    desc.Version = 0x50002;
    desc.fCheckBounds = 1;
    desc.pFormatTypes = types;
    MIDL_TYPE_PICKLING_INFO info = {0x33205054, 3, {0, 0, 0}};
    ULONG first = 0x11223344;
    WCHAR text[] = {0x20ac, 0};
    Record input = {42, 0xbbbbbbbb, &first, text};
    Record *address = &input;
    handle_t handle = NULL;

    for (int ptr = 0; ptr <= 1; ++ptr) {
        _Alignas(8) ULONG stream[16];
        memset(stream, 0xa5, sizeof(stream));
        unsigned long count = 0;
        ULONG size = ptr ? 56 : 48;
        BYTE *format = types + (ptr ? 0 : 4);
        void *object = ptr ? (void *)&address : (void *)&input;
        CHECK(!p_MesEncodeFixedBufferHandleCreate((char *)stream, size, &count, &handle));
        CHECK(p_NdrMesTypeAlignSize2(handle, &info, &desc, format, object) == size);
        p_NdrMesTypeEncode2(handle, &info, &desc, format, object);
        CHECK(count == size);
        CHECK(stream[0] == 0x00081001 && stream[1] == 0xcccccccc);
        CHECK(stream[2] == size - 16 && !stream[3]);
        if (ptr)
            CHECK(stream[4] == 0x20000 && !stream[13]);
        ULONG id = ptr ? 0x20004 : 0x20000;
        const ULONG expected[8] = {42, id, id + 4, first, 2, 0, 2, 0x20ac};
        CHECK(!memcmp(stream + 4 + ptr, expected, sizeof(expected)));
        CHECK(stream[size / 4] == 0xa5a5a5a5);
        CHECK(input.pad == 0xbbbbbbbb && !p_MesHandleFree(handle));

        for (int foreign = 0; foreign <= 1; ++foreign) {
            if (foreign) {
                stream[0] = 0x00080001;
                stream[2] = (size - 16) << 24;
                if (ptr)
                    stream[4] = 0x00000200;
                const ULONG swapped[] = {0x2a000000,
                                         ptr ? 0x04000200 : 0x00000200,
                                         ptr ? 0x08000200 : 0x04000200,
                                         0x44332211,
                                         0x02000000,
                                         0,
                                         0x02000000,
                                         0x0000ac20};
                memcpy(stream + 4 + ptr, swapped, sizeof(swapped));
            }
            ULONG snapshot[16];
            memcpy(snapshot, stream, sizeof(stream));
            Record out = {0};
            Record *result = ptr ? NULL : &out;
            void *dest = ptr ? (void *)&result : (void *)&out;
            CHECK(!p_MesDecodeBufferHandleCreate((char *)stream, size, &handle));
            p_NdrMesTypeDecode2(handle, &info, &desc, format, dest);
            CHECK(result && result->tag == 42 && result->pad == 0);
            CHECK(result->first && result->first != &first && *result->first == first);
            CHECK(result->text && result->text != text && !memcmp(result->text, text, sizeof(text)));
            p_NdrMesTypeFree2(handle, &info, &desc, format, dest);
            CHECK(!memcmp(snapshot, stream, sizeof(stream)));
            CHECK(!p_MesHandleFree(handle));
        }

        RPC_MESSAGE msg = {0};
        MIDL_STUB_MESSAGE stub = {0};
        msg.DataRepresentation = NDR_BIG_ENDIAN;
        msg.Buffer = stream + 4;
        msg.BufferLength = 32 + 4 * ptr;
        stub.RpcMsg = &msg;
        stub.StubDesc = &desc;
        stub.Buffer = stub.BufferStart = msg.Buffer;
        stub.BufferEnd = stub.Buffer + msg.BufferLength;
        BYTE params[] = {11, ptr ? 0 : 1, 0, 0, ptr ? 0 : 4, 0};
        p_NdrConvert2(&stub, params, 1);
        CHECK(stub.Buffer == stub.BufferStart);
        if (ptr)
            CHECK(stream[4] == 0x20000);
        CHECK(!memcmp(stream + 4 + ptr, expected, sizeof(expected)));
        CHECK(stream[size / 4] == 0xa5a5a5a5);
    }
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(exercise() == 0);
    puts("PASS rpc_pickle");
    return 0;
}
