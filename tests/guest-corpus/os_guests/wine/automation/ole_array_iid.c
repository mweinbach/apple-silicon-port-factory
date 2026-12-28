// Win64 OLE Automation SF_HAVEIID arrays require the exact requested
// interface on each local COM packet, including independently owned streams.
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

int main(void) {
    HMODULE aut = LoadLibraryW(L"oleaut32.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(aut && ole);
    BIND(ole, HRESULT, CoInitializeEx, void *, DWORD);
    BIND(ole, void, CoUninitialize, void);
    BIND(ole, HRESULT, CreateStreamOnHGlobal, HGLOBAL, BOOL, IStream **);
    BIND(aut, SAFEARRAY *, SafeArrayCreateVectorEx, VARTYPE, LONG, ULONG, void *);
    BIND(aut, HRESULT, SafeArrayGetIID, SAFEARRAY *, GUID *);
    BIND(aut, HRESULT, SafeArrayGetVartype, SAFEARRAY *, VARTYPE *);
    BIND(aut, ULONG, LPSAFEARRAY_UserSize, ULONG *, ULONG, SAFEARRAY **);
    BIND(aut, BYTE *, LPSAFEARRAY_UserMarshal, ULONG *, BYTE *, SAFEARRAY **);
    BIND(aut, BYTE *, LPSAFEARRAY_UserUnmarshal, ULONG *, BYTE *, SAFEARRAY **);
    BIND(aut, void, LPSAFEARRAY_UserFree, ULONG *, SAFEARRAY **);
    CHECK(CoInitializeEx(NULL, COINIT_APARTMENTTHREADED) == S_OK);
    IID istream = {12, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    SAFEARRAY *src = SafeArrayCreateVectorEx(VT_UNKNOWN, -8, 2, &istream), *dst = NULL;
    CHECK(src && src->pvData);
    IStream *stream = NULL;
    CHECK(CreateStreamOnHGlobal(NULL, TRUE, &stream) == S_OK);
    const BYTE data[5] = {1, 2, 4, 8, 16};
    BYTE out[5] = {0};
    ULONG done = 0;
    CHECK(IStream_Write(stream, data, sizeof(data), &done) == S_OK && done == sizeof(data));
    LARGE_INTEGER zero = {0};
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    ((IStream **)src->pvData)[0] = stream;
    ULONG flags[8] = {MSHCTX_INPROC};
    DWORD words[37];
    BYTE *wire = (BYTE *)words;
    memset(words, 0xcc, sizeof(words));
    CHECK(LPSAFEARRAY_UserSize(flags, 0, &src) == 144);
    CHECK(LPSAFEARRAY_UserMarshal(flags, wire, &src) == wire + 144);
    CHECK(words[5] == 0x800d && words[36] == 0xcccccccc);
    CHECK(!memcmp(wire + 32, &istream, sizeof(istream)));
    CHECK(!memcmp(wire + 80, &istream, sizeof(istream)));
    LPSAFEARRAY_UserFree(flags, &src);
    CHECK(!src);
    CHECK(LPSAFEARRAY_UserUnmarshal(flags, wire, &dst) == wire + 144);
    CHECK(dst && dst->pvData && dst->rgsabound[0].lLbound == -8);
    IID iid;
    VARTYPE kind = VT_EMPTY;
    CHECK(SafeArrayGetIID(dst, &iid) == S_OK && !memcmp(&iid, &istream, sizeof(iid)));
    CHECK(SafeArrayGetVartype(dst, &kind) == S_OK && kind == VT_UNKNOWN);
    CHECK(!((IStream **)dst->pvData)[1]);
    stream = ((IStream **)dst->pvData)[0];
    CHECK(IStream_Read(stream, out, sizeof(out), &done) == S_OK && done == sizeof(out));
    CHECK(!memcmp(out, data, sizeof(out)));
    CHECK(IStream_AddRef(stream) == 2);
    LPSAFEARRAY_UserFree(flags, &dst);
    CHECK(!dst && IStream_Release(stream) == 0);
    CoUninitialize();
    CHECK(FreeLibrary(ole) && FreeLibrary(aut));
    puts("PASS ole_array_iid");
    return 0;
}
