// Exercise the embedded, process-local COM forms of the storage and
// Automation marshalers. No registration or external COM classes.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define COBJMACROS
#include "check.h"
#include <ole2.h>
#include <oleauto.h>
#include <rpcndr.h>

#define BIND(mod, result, symbol, ...)                                          \
    result(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(mod, #symbol); \
    CHECK(symbol != NULL)

static const IID dispatch_iid = {0x20400, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const CLSID class_tag = {0x83f98a70, 0x4be7, 0x4509, {0x83, 0x9e, 0x45, 0x83, 0x24, 0xec, 0x84, 0x27}};

static int dispatch_values(HMODULE aut) {
    BIND(aut, HRESULT, CreateDispTypeInfo, INTERFACEDATA *, LCID, ITypeInfo **);
    BIND(aut, HRESULT, CreateStdDispatch, IUnknown *, void *, ITypeInfo *, IUnknown **);
    BIND(aut, ULONG, VARIANT_UserSize, ULONG *, ULONG, VARIANT *);
    BIND(aut, BYTE *, VARIANT_UserMarshal, ULONG *, BYTE *, VARIANT *);
    BIND(aut, BYTE *, VARIANT_UserUnmarshal, ULONG *, BYTE *, VARIANT *);
    BIND(aut, void, VARIANT_UserFree, ULONG *, VARIANT *);
    BIND(aut, SAFEARRAY *, SafeArrayCreateVector, VARTYPE, LONG, ULONG);
    BIND(aut, ULONG, LPSAFEARRAY_UserSize, ULONG *, ULONG, SAFEARRAY **);
    BIND(aut, BYTE *, LPSAFEARRAY_UserMarshal, ULONG *, BYTE *, SAFEARRAY **);
    BIND(aut, BYTE *, LPSAFEARRAY_UserUnmarshal, ULONG *, BYTE *, SAFEARRAY **);
    BIND(aut, void, LPSAFEARRAY_UserFree, ULONG *, SAFEARRAY **);
    BIND(aut, HRESULT, SafeArrayGetIID, SAFEARRAY *, GUID *);

    INTERFACEDATA empty = {0};
    ITypeInfo *info = NULL;
    IUnknown *inner = NULL;
    DWORD_PTR instance = 0;
    CHECK(CreateDispTypeInfo(&empty, 0x409, &info) == S_OK);
    CHECK(CreateStdDispatch(NULL, &instance, info, &inner) == S_OK);
    ITypeInfo_Release(info);
    IDispatch *disp = NULL;
    CHECK(IUnknown_QueryInterface(inner, &dispatch_iid, (void **)&disp) == S_OK);
    CHECK((void *)inner != (void *)disp);
    IUnknown_Release(inner);

    ULONG flags[8] = {MSHCTX_INPROC};
    ULONGLONG bytes[32] = {0};
    BYTE *wire = (BYTE *)bytes;
    VARIANT v = {0}, result = {0};
    V_VT(&v) = VT_DISPATCH | VT_BYREF;
    V_DISPATCHREF(&v) = &disp;
    CHECK(VARIANT_UserSize(flags, 0, &v) == 104);
    CHECK(VARIANT_UserMarshal(flags, wire, &v) == wire + 104);
    CHECK(VARIANT_UserUnmarshal(flags, wire, &result) == wire + 104);
    CHECK(V_VT(&result) == V_VT(&v) && V_DISPATCHREF(&result) != &disp);
    CHECK(*V_DISPATCHREF(&result) == disp);
    UINT count = 0;
    CHECK(IDispatch_GetTypeInfoCount(*V_DISPATCHREF(&result), &count) == S_OK && count == 1);
    VARIANT_UserFree(flags, &result);
    CHECK(V_VT(&result) == VT_EMPTY);

    SAFEARRAY *src = SafeArrayCreateVector(VT_DISPATCH, -1, 2), *dst = NULL;
    CHECK(src && src->pvData);
    ((IDispatch **)src->pvData)[1] = disp;
    CHECK(LPSAFEARRAY_UserSize(flags, 0, &src) == 144);
    CHECK(LPSAFEARRAY_UserMarshal(flags, wire, &src) == wire + 144);
    LPSAFEARRAY_UserFree(flags, &src);
    CHECK(!src);
    CHECK(LPSAFEARRAY_UserUnmarshal(flags, wire, &dst) == wire + 144);
    CHECK(dst && dst->pvData && dst->rgsabound[0].lLbound == -1);
    GUID received;
    CHECK(SafeArrayGetIID(dst, &received) == S_OK);
    CHECK(!memcmp(&received, &dispatch_iid, sizeof(received)));
    CHECK(!((IDispatch **)dst->pvData)[0]);
    CHECK(((IDispatch **)dst->pvData)[1] == disp);
    count = 0;
    CHECK(IDispatch_GetTypeInfoCount(disp, &count) == S_OK && count == 1);
    LPSAFEARRAY_UserFree(flags, &dst);
    CHECK(!dst);
    return 0;
}

static int storage_value(HMODULE ole) {
    BIND(ole, HRESULT, CreateILockBytesOnHGlobal, HGLOBAL, BOOL, ILockBytes **);
    BIND(ole, HRESULT, StgCreateDocfileOnILockBytes, ILockBytes *, DWORD, DWORD, IStorage **);
    BIND(ole, HRESULT, WriteClassStg, IStorage *, REFCLSID);
    BIND(ole, HRESULT, ReadClassStg, IStorage *, CLSID *);
    BIND(ole, ULONG, STGMEDIUM_UserSize, ULONG *, ULONG, STGMEDIUM *);
    BIND(ole, BYTE *, STGMEDIUM_UserMarshal, ULONG *, BYTE *, STGMEDIUM *);
    BIND(ole, BYTE *, STGMEDIUM_UserUnmarshal, ULONG *, BYTE *, STGMEDIUM *);
    BIND(ole, void, STGMEDIUM_UserFree, ULONG *, STGMEDIUM *);
    ILockBytes *backing = NULL;
    CHECK(CreateILockBytesOnHGlobal(NULL, TRUE, &backing) == S_OK);
    STGMEDIUM src = {0}, dst = {0};
    src.tymed = TYMED_ISTORAGE;
    DWORD mode = STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE;
    CHECK(StgCreateDocfileOnILockBytes(backing, mode, 0, &src.pstg) == S_OK);
    ILockBytes_Release(backing);
    CHECK(WriteClassStg(src.pstg, &class_tag) == S_OK);
    DWORD words[24] = {0};
    BYTE *wire = (BYTE *)words;
    ULONG flags[8] = {MSHCTX_INPROC};
    CHECK(STGMEDIUM_UserSize(flags, 0, &src) == 88);
    CHECK(STGMEDIUM_UserMarshal(flags, wire, &src) == wire + 88);
    CHECK(words[0] == TYMED_ISTORAGE && words[1] && !words[2]);
    CHECK(words[3] == 68 && words[4] == 68 && words[5] == 0x574f454d);
    STGMEDIUM_UserFree(flags, &src);
    CHECK(src.tymed == TYMED_NULL);
    CHECK(STGMEDIUM_UserUnmarshal(flags, wire, &dst) == wire + 88);
    CHECK(dst.tymed == TYMED_ISTORAGE && dst.pstg);
    CLSID result;
    CHECK(ReadClassStg(dst.pstg, &result) == S_OK);
    CHECK(!memcmp(&result, &class_tag, sizeof(result)));
    STGMEDIUM_UserFree(flags, &dst);
    return 0;
}

static int allocator_thunks(HMODULE ole, HMODULE rpc) {
    BIND(ole, BYTE *, SNB_UserMarshal, ULONG *, BYTE *, SNB *);
    BIND(ole, BYTE *, SNB_UserUnmarshal, ULONG *, BYTE *, SNB *);
    BIND(ole, void, SNB_UserFree, ULONG *, SNB *);
    ULONG wire[8];
    RPC_MESSAGE msg = {0};
    MIDL_STUB_MESSAGE stub = {0};
    USER_MARSHAL_CB cb = {0};
    msg.Buffer = wire;
    msg.BufferLength = sizeof(wire);
    stub.RpcMsg = &msg;
    stub.Buffer = (BYTE *)wire;
    cb.Flags = MAKELONG(MSHCTX_LOCAL, NDR_LOCAL_DATA_REPRESENTATION);
    cb.pStubMsg = &stub;
    cb.Signature = USER_MARSHAL_CB_SIGNATURE;
    OLECHAR *items[] = {L"abc", NULL};
    SNB list = items;
    cb.CBType = USER_MARSHAL_CB_MARSHALL;
    CHECK(SNB_UserMarshal(&cb.Flags, (BYTE *)wire, &list) == (BYTE *)wire + 20);
    for (int i = 0; i != 2; ++i) {
        stub.pfnAllocate = (void *)GetProcAddress(i ? rpc : ole, i ? "NdrOleAllocate" : "CoTaskMemAlloc");
        stub.pfnFree = (void *)GetProcAddress(i ? rpc : ole, i ? "NdrOleFree" : "CoTaskMemFree");
        CHECK(stub.pfnAllocate && stub.pfnFree);
        cb.CBType = USER_MARSHAL_CB_UNMARSHALL;
        SNB received = NULL;
        CHECK(SNB_UserUnmarshal(&cb.Flags, (BYTE *)wire, &received) == (BYTE *)wire + 20);
        CHECK(received && !wcscmp(received[0], L"abc") && !received[1]);
        cb.CBType = USER_MARSHAL_CB_FREE;
        SNB_UserFree(&cb.Flags, &received);
        CHECK(!received);
    }
    return 0;
}

int main(void) {
    HMODULE aut = LoadLibraryW(L"oleaut32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(aut && ole && rpc);
    BIND(ole, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ole, void, CoUninitialize, void);
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);
    CHECK(!dispatch_values(aut));
    CHECK(!storage_value(ole));
    CHECK(!allocator_thunks(ole, rpc));
    CoUninitialize();
    CHECK(FreeLibrary(aut) && FreeLibrary(ole) && FreeLibrary(rpc));
    puts("PASS ole_interfaces");
    return 0;
}
