// Exercise Win64 call shapes, a guest allocator pair and Automation ordinals.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#include <ole2.h>
#include <oleauto.h>
#include <rpcndr.h>

#define BIND(mod, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(mod, #symbol); \
    CHECK(symbol != NULL)
#define ORD(mod, symbol, id) CHECK((void *)symbol == (void *)GetProcAddress(mod, MAKEINTRESOURCEA(id)))

static volatile ULONG allocations, frees;
static void *WINAPI allocate_names(SIZE_T bytes) {
    ++allocations;
    return HeapAlloc(GetProcessHeap(), 0, bytes);
}

static void WINAPI free_names(void *p) {
    if (HeapFree(GetProcessHeap(), 0, p))
        ++frees;
}

static int automation(HMODULE dll) {
    BIND(dll, ULONG, VARIANT_UserSize, ULONG *, ULONG, VARIANT *);
    BIND(dll, BYTE *, VARIANT_UserMarshal, ULONG *, BYTE *, VARIANT *);
    BIND(dll, BYTE *, VARIANT_UserUnmarshal, ULONG *, BYTE *, VARIANT *);
    BIND(dll, void, VARIANT_UserFree, ULONG *, VARIANT *);
    BIND(dll, ULONG, LPSAFEARRAY_UserSize, ULONG *, ULONG, SAFEARRAY **);
    BIND(dll, BYTE *, LPSAFEARRAY_UserMarshal, ULONG *, BYTE *, SAFEARRAY **);
    BIND(dll, BYTE *, LPSAFEARRAY_UserUnmarshal, ULONG *, BYTE *, SAFEARRAY **);
    BIND(dll, void, LPSAFEARRAY_UserFree, ULONG *, SAFEARRAY **);
    BIND(dll, SAFEARRAY *, SafeArrayCreateVector, VARTYPE, LONG, ULONG);
    BIND(dll, HRESULT, SafeArrayDestroy, SAFEARRAY *);
    ORD(dll, VARIANT_UserSize, 287);
    ORD(dll, VARIANT_UserMarshal, 288);
    ORD(dll, VARIANT_UserUnmarshal, 289);
    ORD(dll, VARIANT_UserFree, 290);
    ORD(dll, LPSAFEARRAY_UserSize, 291);
    ORD(dll, LPSAFEARRAY_UserMarshal, 292);
    ORD(dll, LPSAFEARRAY_UserUnmarshal, 293);
    ORD(dll, LPSAFEARRAY_UserFree, 294);

    ULONGLONG backing[16];
    BYTE *wire = (BYTE *)backing;
    memset(wire, 0xcc, sizeof(backing));
    ULONG flags = MSHCTX_DIFFERENTMACHINE;
    VARIANT input = {0}, output = {0};
    double number = -7.25;
    V_VT(&input) = VT_R8 | VT_BYREF;
    V_R8REF(&input) = &number;
    CHECK(VARIANT_UserSize(&flags, 1, &input) == 40);
    CHECK(VARIANT_UserMarshal(&flags, wire + 1, &input) == wire + 40);
    CHECK(backing[0] == 0xccccccccccccccccULL && backing[1] == 4);
    CHECK(VARIANT_UserUnmarshal(&flags, wire + 1, &output) == wire + 40);
    CHECK(V_VT(&output) == V_VT(&input) && V_R8REF(&output) != &number);
    CHECK(*V_R8REF(&output) == -7.25);
    VARIANT_UserFree(&flags, &output);
    CHECK(V_VT(&output) == VT_EMPTY);

    SAFEARRAY *a = SafeArrayCreateVector(VT_I4, -4, 3), *b = NULL;
    const LONG values[3] = {9, -27, 81};
    CHECK(a && a->pvData);
    memcpy(a->pvData, values, sizeof(values));
    CHECK(LPSAFEARRAY_UserSize(&flags, 1, &a) == 60);
    CHECK(LPSAFEARRAY_UserMarshal(&flags, wire + 1, &a) == wire + 60);
    CHECK(LPSAFEARRAY_UserUnmarshal(&flags, wire + 1, &b) == wire + 60);
    CHECK(b && b != a && b->rgsabound[0].lLbound == -4);
    CHECK(b->pvData != a->pvData && !memcmp(b->pvData, values, sizeof(values)));
    LPSAFEARRAY_UserFree(&flags, &b);
    CHECK(!b);

    V_VT(&input) = VT_ARRAY | VT_I4;
    V_ARRAY(&input) = a;
    CHECK(VARIANT_UserSize(&flags, 0, &input) == 80);
    CHECK(VARIANT_UserMarshal(&flags, wire, &input) == wire + 80);
    CHECK(VARIANT_UserUnmarshal(&flags, wire, &output) == wire + 80);
    CHECK(V_ARRAY(&output) && V_ARRAY(&output) != a);
    CHECK(SafeArrayDestroy(a) == S_OK);
    CHECK(!memcmp(V_ARRAY(&output)->pvData, values, sizeof(values)));
    VARIANT_UserFree(&flags, &output);
    return 0;
}

static int storage(HMODULE dll) {
    BIND(dll, ULONG, SNB_UserSize, ULONG *, ULONG, SNB *);
    BIND(dll, BYTE *, SNB_UserMarshal, ULONG *, BYTE *, SNB *);
    BIND(dll, BYTE *, SNB_UserUnmarshal, ULONG *, BYTE *, SNB *);
    BIND(dll, void, SNB_UserFree, ULONG *, SNB *);
    BIND(dll, ULONG, STGMEDIUM_UserSize, ULONG *, ULONG, STGMEDIUM *);
    BIND(dll, BYTE *, STGMEDIUM_UserMarshal, ULONG *, BYTE *, STGMEDIUM *);
    BIND(dll, BYTE *, STGMEDIUM_UserUnmarshal, ULONG *, BYTE *, STGMEDIUM *);
    BIND(dll, void, STGMEDIUM_UserFree, ULONG *, STGMEDIUM *);

    ULONGLONG backing[16] = {0};
    BYTE *wire = (BYTE *)backing;
    RPC_MESSAGE rpc = {0};
    MIDL_STUB_MESSAGE stub = {0};
    USER_MARSHAL_CB cb = {0};
    rpc.Buffer = wire;
    rpc.BufferLength = sizeof(backing);
    stub.RpcMsg = &rpc;
    stub.Buffer = wire;
    stub.pfnAllocate = allocate_names;
    stub.pfnFree = free_names;
    cb.Flags = MAKELONG(MSHCTX_LOCAL, NDR_LOCAL_DATA_REPRESENTATION);
    cb.pStubMsg = &stub;
    cb.Signature = USER_MARSHAL_CB_SIGNATURE;
    OLECHAR *items[] = {L"one", L"\u03a9", NULL};
    SNB names = items, result = NULL;
    CHECK(SNB_UserSize(&cb.Flags, 0, &names) == 24);
    cb.CBType = USER_MARSHAL_CB_MARSHALL;
    CHECK(SNB_UserMarshal(&cb.Flags, wire, &names) == wire + 24);
    cb.CBType = USER_MARSHAL_CB_UNMARSHALL;
    CHECK(SNB_UserUnmarshal(&cb.Flags, wire, &result) == wire + 24);
    CHECK(allocations == 1 && result && !result[2]);
    CHECK(!wcscmp(result[0], items[0]) && !wcscmp(result[1], items[1]));
    cb.CBType = USER_MARSHAL_CB_FREE;
    SNB_UserFree(&cb.Flags, &result);
    CHECK(frees == 1);

    STGMEDIUM src = {0}, dst = {0};
    src.tymed = TYMED_HGLOBAL;
    src.hGlobal = GlobalAlloc(GMEM_MOVEABLE, 5);
    CHECK(src.hGlobal);
    BYTE *data = GlobalLock(src.hGlobal);
    CHECK(data);
    memcpy(data, "a\0bcd", 5);
    GlobalUnlock(src.hGlobal);
    for (ULONG flags = MSHCTX_DIFFERENTMACHINE; flags <= MSHCTX_INPROC; ++flags) {
        ULONG n = flags == MSHCTX_INPROC ? 24 : 37;
        CHECK(STGMEDIUM_UserSize(&flags, 0, &src) == n);
        CHECK(STGMEDIUM_UserMarshal(&flags, wire, &src) == wire + n);
        CHECK(STGMEDIUM_UserUnmarshal(&flags, wire, &dst) == wire + n);
        CHECK(dst.tymed == TYMED_HGLOBAL && dst.hGlobal);
        CHECK((dst.hGlobal == src.hGlobal) == (flags == MSHCTX_INPROC));
        data = GlobalLock(dst.hGlobal);
        CHECK(data && !memcmp(data, "a\0bcd", 5));
        GlobalUnlock(dst.hGlobal);
        STGMEDIUM_UserFree(&flags, &dst);
        CHECK(dst.tymed == TYMED_NULL && GlobalSize(src.hGlobal) == 5);
    }
    CHECK(!GlobalFree(src.hGlobal));

    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(gdi);
    BIND(gdi, HBITMAP, CreateBitmap, int, int, UINT, UINT, const void *);
    BIND(gdi, LONG, GetBitmapBits, HBITMAP, LONG, void *);
    BIND(gdi, DWORD, GetObjectType, HGDIOBJ);
    BIND(gdi, BOOL, DeleteObject, HGDIOBJ);
    const DWORD pixels[4] = {0x00112233, 0x44556677, 0x8899aabb, 0xccddeeff};
    src.tymed = TYMED_GDI;
    src.hBitmap = CreateBitmap(2, 2, 1, 32, pixels);
    CHECK(src.hBitmap);
    for (ULONG flags = MSHCTX_DIFFERENTMACHINE; flags <= MSHCTX_INPROC; ++flags) {
        const BOOL borrowed = flags == MSHCTX_INPROC;
        ULONG n = borrowed ? 20 : 60;
        CHECK(STGMEDIUM_UserSize(&flags, 0, &src) == n);
        CHECK(STGMEDIUM_UserMarshal(&flags, wire, &src) == wire + n);
        CHECK(STGMEDIUM_UserUnmarshal(&flags, wire, &dst) == wire + n);
        CHECK(dst.tymed == TYMED_GDI && dst.hBitmap);
        HBITMAP copy = dst.hBitmap;
        CHECK((copy == src.hBitmap) == borrowed);
        DWORD actual[4] = {0};
        CHECK(GetBitmapBits(copy, sizeof(actual), actual) == sizeof(actual));
        CHECK(!memcmp(actual, pixels, sizeof(pixels)));
        STGMEDIUM_UserFree(&flags, &dst);
        CHECK(dst.tymed == TYMED_NULL);
        CHECK(GetObjectType(copy) == (borrowed ? OBJ_BITMAP : 0));
        CHECK(GetObjectType(src.hBitmap) == OBJ_BITMAP);
    }
    CHECK(DeleteObject(src.hBitmap));
    CHECK(FreeLibrary(gdi));
    return 0;
}

int main(void) {
    HMODULE aut = LoadLibraryW(L"oleaut32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(aut && ole);
    CHECK(!automation(aut) && !storage(ole));
    CHECK(FreeLibrary(ole) && FreeLibrary(aut));
    puts("PASS ole_wire");
    return 0;
}
