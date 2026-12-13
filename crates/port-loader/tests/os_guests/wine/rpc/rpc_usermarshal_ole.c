// The callbacks in these MIDL tables come from GetProcAddress on builtin
// DLLs. Verify both the synthetic image identity and the typed dispatch.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <oleauto.h>
#include <objidl.h>

#define BIND(module, name)                                              \
    __typeof__(&name) p_##name = (void *)GetProcAddress(module, #name); \
    CHECK(p_##name)
#define ROUTINES(table, module, type)                                                                    \
    do {                                                                                                 \
        (table).pfnBufferSize = (void *)GetProcAddress(module, #type "_UserSize");                       \
        (table).pfnMarshall = (void *)GetProcAddress(module, #type "_UserMarshal");                      \
        (table).pfnUnmarshall = (void *)GetProcAddress(module, #type "_UserUnmarshal");                  \
        (table).pfnFree = (void *)GetProcAddress(module, #type "_UserFree");                             \
        CHECK((table).pfnBufferSize && (table).pfnMarshall && (table).pfnUnmarshall && (table).pfnFree); \
    } while (0)

static _Alignas(8) BYTE wire[96];
static const BYTE string_type[] = {0xb4, 0x83, 0, 0, 8, 0, 0, 0, 0, 0};
static const BYTE window_type[] = {0xb4, 3, 1, 0, 8, 0, 0, 0, 0, 0};

_Static_assert(sizeof(STGMEDIUM) == 24 && sizeof(SNB) == 8, "Win64 OLE objects");
static const BYTE snb[] = {0xb4, 3, 0, 0, 8, 0, 0, 0, 0, 0};
static const BYTE medium[] = {0xb4, 3, 1, 0, 24, 0, 0, 0, 0, 0};

static int check_storage(HMODULE rpc, HMODULE ole) {
    BIND(rpc, NdrClientInitializeNew);
    BIND(rpc, NdrOleAllocate);
    BIND(rpc, NdrOleFree);
    BIND(rpc, NdrUserMarshalBufferSize);
    BIND(rpc, NdrUserMarshalMarshall);
    BIND(rpc, NdrUserMarshalMemorySize);
    BIND(rpc, NdrUserMarshalUnmarshall);
    BIND(rpc, NdrUserMarshalFree);
    USER_MARSHAL_ROUTINE_QUADRUPLE table[2];
    ROUTINES(table[0], ole, SNB);
    ROUTINES(table[1], ole, STGMEDIUM);
    MIDL_STUB_DESC desc = {0};
    RPC_MESSAGE msg = {0};
    MIDL_STUB_MESSAGE stub = {0};
    desc.pfnAllocate = p_NdrOleAllocate;
    desc.pfnFree = p_NdrOleFree;
    desc.aUserMarshalQuadruple = table;
    p_NdrClientInitializeNew(&msg, &stub, &desc, 0);
    msg.Buffer = wire;
    msg.BufferLength = sizeof(wire);
    stub.BufferStart = wire;
    stub.BufferEnd = wire + sizeof(wire);
    stub.dwDestContext = 0; // local, by value
    stub.Buffer = wire + 1;
    stub.BufferLength = 1;
    WCHAR *list[] = {L"A", L"BC", NULL};
    SNB names = list, received = NULL;
    p_NdrUserMarshalBufferSize(&stub, (BYTE *)&names, snb);
    CHECK(stub.BufferLength == 26);
    CHECK(!p_NdrUserMarshalMarshall(&stub, (BYTE *)&names, snb));
    DWORD counts[] = {5, 2, 5};
    CHECK(stub.Buffer == wire + 26 && !memcmp(wire + 4, counts, 12));
    stub.Buffer = wire + 1;
    BYTE *out = (BYTE *)&received;
    CHECK(!p_NdrUserMarshalUnmarshall(&stub, &out, snb, 0));
    CHECK(received && received != list && received[0] && received[1] && !received[2]);
    CHECK(!memcmp(received[0], L"A", 4) && !memcmp(received[1], L"BC", 6));
    p_NdrUserMarshalFree(&stub, (BYTE *)&received, snb);
    CHECK(!received);
    STGMEDIUM source = {0}, copy = {0};
    source.tymed = TYMED_HGLOBAL;
    source.hGlobal = GlobalAlloc(GMEM_MOVEABLE, 7);
    CHECK(source.hGlobal && GlobalSize(source.hGlobal) == 7);
    BYTE *data = GlobalLock(source.hGlobal);
    CHECK(data);
    memcpy(data, "storage", 7);
    GlobalUnlock(source.hGlobal);
    stub.Buffer = wire + 1;
    stub.BufferLength = 1;
    memset(wire, 0xa5, sizeof(wire));
    p_NdrUserMarshalBufferSize(&stub, (BYTE *)&source, medium);
    CHECK(stub.BufferLength == 43);
    CHECK(!p_NdrUserMarshalMarshall(&stub, (BYTE *)&source, medium));
    CHECK(stub.Buffer == wire + 43 && !memcmp(wire + 36, "storage", 7) && wire[43] == 0xa5);
    stub.Buffer = wire + 1;
    out = (BYTE *)&copy;
    CHECK(!p_NdrUserMarshalUnmarshall(&stub, &out, medium, 0));
    CHECK(copy.tymed == TYMED_HGLOBAL && copy.hGlobal && copy.hGlobal != source.hGlobal);
    data = GlobalLock(copy.hGlobal);
    CHECK(data && !memcmp(data, "storage", 7));
    GlobalUnlock(copy.hGlobal);
    p_NdrUserMarshalFree(&stub, (BYTE *)&copy, medium);
    CHECK(copy.tymed == TYMED_NULL && !copy.hGlobal);
    CHECK(!GlobalFree(source.hGlobal));

    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(gdi);
    BIND(gdi, SetMetaFileBitsEx);
    BIND(gdi, GetMetaFileBitsEx);
    BIND(gdi, DeleteMetaFile);
    ROUTINES(table[0], ole, HMETAFILE);
    ROUTINES(table[1], ole, HMETAFILEPICT);
    // METAHEADER, META_SETWINDOWORG, META_EOF. The payload ends on a WORD.
    static const BYTE bits[] = {
        1, 0, 9, 0, 0, 3,  17, 0,    0,    0, 0, 0, 5, 0, 0, 0, 0,
        0, 5, 0, 0, 0, 11, 2,  0xfe, 0xff, 9, 0, 3, 0, 0, 0, 0, 0,
    };
    _Static_assert(sizeof(METAFILEPICT) == 24 && sizeof(HMETAFILE) == 8, "Win64 classic metafiles");
    HMETAFILE original = p_SetMetaFileBitsEx(sizeof(bits), bits);
    CHECK(original);
    HGLOBAL picture = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, sizeof(METAFILEPICT));
    CHECK(picture);
    METAFILEPICT *view = GlobalLock(picture);
    CHECK(view);
    *view = (METAFILEPICT){MM_ISOTROPIC, -256, 320, original};
    GlobalUnlock(picture);
    for (int pict = 0; pict < 2; ++pict) {
        const BYTE format[] = {0xb4, 0x83, (BYTE)pict, 0, 8, 0, 0, 0, 0, 0};
        BYTE *input = pict ? (BYTE *)&picture : (BYTE *)&original;
        const size_t end = (pict ? 48 : 24) + sizeof(bits);
        memset(wire, 0xa5, sizeof(wire));
        stub.Buffer = wire + 1;
        stub.BufferLength = 1;
        p_NdrUserMarshalBufferSize(&stub, input, format);
        CHECK(stub.BufferLength == end);
        msg.BufferLength = (unsigned int)end;
        CHECK(!p_NdrUserMarshalMarshall(&stub, input, format));
        CHECK(stub.Buffer == wire + end && wire[end] == 0xa5 && !memcmp(wire + 4, "User", 4));
        CHECK(!memcmp(wire + end - sizeof(bits), bits, sizeof(bits)));
        if (pict)
            CHECK(!memcmp(wire + 28, "User", 4));
        stub.Buffer = wire + 1;
        stub.MemorySize = 0;
        CHECK(p_NdrUserMarshalMemorySize(&stub, format) == 8 && stub.Buffer == wire + end);
        stub.Buffer = wire + 1;
        HGLOBAL picture_copy = NULL;
        HMETAFILE file_copy = NULL;
        out = pict ? (BYTE *)&picture_copy : (BYTE *)&file_copy;
        CHECK(!p_NdrUserMarshalUnmarshall(&stub, &out, format, 0));
        CHECK(stub.Buffer == wire + end);
        if (pict) {
            CHECK(picture_copy && picture_copy != picture);
            view = GlobalLock(picture_copy);
            CHECK(view && view->mm == MM_ISOTROPIC && view->xExt == -256 && view->yExt == 320);
            file_copy = view->hMF;
            GlobalUnlock(picture_copy);
        }
        CHECK(file_copy && file_copy != original);
        BYTE readback[sizeof(bits)];
        CHECK(p_GetMetaFileBitsEx(file_copy, sizeof(readback), readback) == sizeof(bits));
        CHECK(!memcmp(readback, bits, sizeof(bits)));
        HMETAFILE released = file_copy;
        p_NdrUserMarshalFree(&stub, out, format);
        CHECK(!p_GetMetaFileBitsEx(released, 0, NULL));
        CHECK(p_GetMetaFileBitsEx(original, 0, NULL) == sizeof(bits));
    }
    CHECK(!GlobalFree(picture));
    CHECK(p_DeleteMetaFile(original));
    CHECK(FreeLibrary(gdi));
    return 0;
}

int main(void) {
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    HMODULE automation = LoadLibraryW(L"oleaut32.dll");
    HMODULE base = LoadLibraryW(L"combase.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(rpc && automation && base && ole);
    BIND(rpc, NdrClientInitializeNew);
    BIND(rpc, NdrUserMarshalBufferSize);
    BIND(rpc, NdrUserMarshalMarshall);
    BIND(rpc, NdrUserMarshalMemorySize);
    BIND(rpc, NdrUserMarshalUnmarshall);
    BIND(rpc, NdrUserMarshalFree);
    BIND(automation, SysAllocStringLen);
    BIND(automation, SysStringLen);
    USER_MARSHAL_ROUTINE_QUADRUPLE table[2];
    ROUTINES(table[0], automation, BSTR);
    MIDL_STUB_DESC desc = {0};
    RPC_MESSAGE message = {0};
    MIDL_STUB_MESSAGE stub = {0};
    desc.aUserMarshalQuadruple = table;
    p_NdrClientInitializeNew(&message, &stub, &desc, 0);
    message.Buffer = wire;
    message.BufferLength = sizeof(wire);
    stub.BufferStart = wire;
    stub.BufferEnd = wire + sizeof(wire);
    stub.Buffer = wire + 1;
    stub.BufferLength = 1;
    stub.dwDestContext = 3;
    memset(wire, 0xa5, sizeof(wire));
    WCHAR text[] = {'A', 0, 'B'};
    BSTR source = p_SysAllocStringLen(text, 3);
    CHECK(source && p_SysStringLen(source) == 3);
    p_NdrUserMarshalBufferSize(&stub, (BYTE *)&source, string_type);
    CHECK(stub.BufferLength == 26);
    CHECK(!p_NdrUserMarshalMarshall(&stub, (BYTE *)&source, string_type));
    CHECK(stub.Buffer == wire + 26 && wire[26] == 0xa5);
    DWORD header[] = {3, 6, 3};
    CHECK(!memcmp(wire + 4, "User", 4) && !memcmp(wire + 8, header, 12));
    CHECK(!memcmp(wire + 20, text, 6));
    stub.Buffer = wire + 1;
    CHECK(p_NdrUserMarshalMemorySize(&stub, string_type) == 8);
    CHECK(stub.Buffer == wire + 26);
    stub.Buffer = wire + 1;
    BSTR result = NULL;
    BYTE *slot = (BYTE *)&result;
    CHECK(!p_NdrUserMarshalUnmarshall(&stub, &slot, string_type, 0));
    CHECK(slot == (BYTE *)&result && result && source != result && p_SysStringLen(result) == 3);
    CHECK(!memcmp(result, text, 6) && stub.Buffer == wire + 26);
    p_NdrUserMarshalFree(&stub, (BYTE *)&result, string_type);
    p_NdrUserMarshalFree(&stub, (BYTE *)&source, string_type);
    CHECK(!result && !source);

    HMODULE modules[] = {base, ole};
    for (int i = 0; i != 2; ++i) {
        ROUTINES(table[1], modules[i], HWND);
        memset(wire, 0xa5, sizeof(wire));
        stub.Buffer = wire + 1;
        stub.BufferLength = 1;
        uint64_t window = UINT64_C(0x1234567880000042);
        p_NdrUserMarshalBufferSize(&stub, (BYTE *)&window, window_type);
        CHECK(stub.BufferLength == 12);
        CHECK(!p_NdrUserMarshalMarshall(&stub, (BYTE *)&window, window_type));
        DWORD expected[] = {0x48746457, 0x80000042};
        CHECK(stub.Buffer == wire + 12 && !memcmp(wire + 4, expected, 8) && wire[12] == 0xa5);
        window = 0;
        slot = (BYTE *)&window;
        stub.Buffer = wire + 1;
        CHECK(!p_NdrUserMarshalUnmarshall(&stub, &slot, window_type, 0));
        p_NdrUserMarshalFree(&stub, (BYTE *)&window, window_type);
        CHECK(slot == (BYTE *)&window && window == UINT64_C(0xffffffff80000042));
    }
    CHECK(check_storage(rpc, ole) == 0);
    CHECK(FreeLibrary(ole));
    CHECK(FreeLibrary(base));
    CHECK(FreeLibrary(automation));
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_usermarshal_ole");
    return 0;
}
