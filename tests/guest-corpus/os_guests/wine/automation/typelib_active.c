#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oleauto.h>

static const GUID clsid = {0x0000033a, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID streamid = {0x0000000c, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID marshalid = {0x00000003, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID infoid = {0x00020401, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID libid = {0x12ef4eba, 0x1234, 0x4321, {0xc0, 1, 7, 5, 3, 2, 1, 0x46}};

static const GUID fetchid = {0xaac1c2d3, 0x5432, 0x4321, {0x80, 0, 7, 2, 9, 2, 1, 0x41}};
struct receiver {
    void **table;
    ITypeInfo *application;
    unsigned calls;
};
static HRESULT WINAPI fetch_stream(struct receiver *self, IStream **stream) {
    self->calls++;
    return ITypeInfo_CreateInstance(self->application, NULL, &streamid, (void **)stream);
}
static int fetch_type(ICreateTypeLib2 *builder, ITypeInfo **reader) {
    ICreateTypeInfo *stream = NULL, *fetch = NULL;
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"IStream", TKIND_INTERFACE, &stream) == S_OK);
    CHECK(ICreateTypeInfo_SetGuid(stream, &streamid) == S_OK);
    CHECK(ICreateTypeInfo_LayOut(stream) == S_OK);
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"IFetch", TKIND_INTERFACE, &fetch) == S_OK);
    CHECK(ICreateTypeInfo_SetGuid(fetch, &fetchid) == S_OK);
    ITypeInfo *streamreader = NULL;
    CHECK(ICreateTypeInfo_QueryInterface(stream, &infoid, (void **)&streamreader) == S_OK);
    HREFTYPE href = 0;
    CHECK(ICreateTypeInfo_AddRefTypeInfo(fetch, streamreader, &href) == S_OK);
    ITypeInfo_Release(streamreader);
    ICreateTypeInfo_Release(stream);
    TYPEDESC iface = {0}, pointer = {0};
    iface.vt = VT_USERDEFINED;
    iface.hreftype = href;
    pointer.vt = VT_PTR;
    pointer.lptdesc = &iface;
    ELEMDESC param = {0};
    param.tdesc.vt = VT_PTR;
    param.tdesc.lptdesc = &pointer;
    param.paramdesc.wParamFlags = PARAMFLAG_FOUT;
    FUNCDESC method = {0};
    method.memid = 5;
    method.funckind = FUNC_PUREVIRTUAL;
    method.invkind = INVOKE_FUNC;
    method.callconv = CC_STDCALL;
    method.cParams = 1;
    method.lprgelemdescParam = &param;
    method.elemdescFunc.tdesc.vt = VT_HRESULT;
    CHECK(ICreateTypeInfo_AddFuncDesc(fetch, 0, &method) == S_OK);
    LPOLESTR names[] = {L"Fetch", L"stream"};
    CHECK(ICreateTypeInfo_SetFuncAndParamNames(fetch, 0, names, 2) == S_OK);
    CHECK(ICreateTypeInfo_LayOut(fetch) == S_OK);
    CHECK(ICreateTypeInfo_QueryInterface(fetch, &infoid, (void **)reader) == S_OK && *reader);
    ICreateTypeInfo_Release(fetch);
    return 0;
}

static int test(HMODULE dll, ITypeInfo *info, ITypeInfo *fetch) {
    HRESULT(WINAPI * publish)(IUnknown *, REFCLSID, DWORD, DWORD *) =
        (void *)GetProcAddress(dll, "RegisterActiveObject");
    HRESULT(WINAPI * revoke)(DWORD, void *) = (void *)GetProcAddress(dll, "RevokeActiveObject");
    CHECK(publish && revoke);
    IStream *stream = NULL;
    CHECK(CreateStreamOnHGlobal(NULL, TRUE, &stream) == S_OK && stream);
    DWORD cookie = 0;
    CHECK(publish((IUnknown *)stream, &clsid, 0, &cookie) == S_OK);
    void *out = (void *)(uintptr_t)1;
    CHECK(ITypeInfo_CreateInstance(info, (IUnknown *)stream, &streamid, &out) == CLASS_E_NOAGGREGATION &&
          !out);
    CHECK(ITypeInfo_CreateInstance(info, NULL, &streamid, &out) == S_OK && out == stream);
    IUnknown_Release((IUnknown *)out);
    CHECK(ITypeInfo_CreateInstance(info, NULL, &marshalid, &out) == S_OK && out && out != stream);
    IUnknown_Release((IUnknown *)out);
    void *table[] = {(void *)fetch_stream};
    struct receiver receiver = {table, info, 0};
    VARIANT arg = {0};
    IUnknown *returned = NULL;
    V_VT(&arg) = VT_BYREF | VT_UNKNOWN;
    V_UNKNOWNREF(&arg) = &returned;
    DISPPARAMS dp = {&arg, NULL, 1, 0};
    UINT error = ~0u;
    CHECK(ITypeInfo_Invoke(fetch, &receiver, 5, DISPATCH_METHOD, &dp, NULL, NULL, &error) == S_OK);
    CHECK(receiver.calls == 1 && returned == (IUnknown *)stream);
    IUnknown_Release(returned);
    V_UNKNOWNREF(&arg) = NULL;
    CHECK(ITypeInfo_Invoke(fetch, &receiver, 5, DISPATCH_METHOD, &dp, NULL, NULL, &error) == E_INVALIDARG);
    CHECK(receiver.calls == 1 && error == 0);
    CHECK(revoke(cookie, NULL) == S_OK);
    CHECK(IStream_Release(stream) == 0);
    CHECK(ITypeInfo_CreateInstance(info, NULL, &marshalid, &out) == S_OK && out);
    IUnknown_Release((IUnknown *)out);
    return 0;
}

static int run(const WCHAR *file) {
    HMODULE dll = LoadLibraryW(L"oleaut32.dll");
    CHECK(dll);
    HRESULT(WINAPI * create)(SYSKIND, LPCOLESTR, ICreateTypeLib2 **) =
        (void *)GetProcAddress(dll, "CreateTypeLib2");
    HRESULT(WINAPI * load)(LPCOLESTR, REGKIND, ITypeLib **) = (void *)GetProcAddress(dll, "LoadTypeLibEx");
    CHECK(create && load);
    ICreateTypeLib2 *builder = NULL;
    CHECK(create(SYS_WIN64, file, &builder) == S_OK && builder);
    CHECK(ICreateTypeLib2_SetName(builder, L"Active") == S_OK);
    CHECK(ICreateTypeLib2_SetGuid(builder, &libid) == S_OK);
    ICreateTypeInfo *classinfo = NULL;
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"Application", TKIND_COCLASS, &classinfo) == S_OK);
    CHECK(ICreateTypeInfo_SetGuid(classinfo, &clsid) == S_OK);
    CHECK(ICreateTypeInfo_SetTypeFlags(classinfo, TYPEFLAG_FAPPOBJECT | TYPEFLAG_FCANCREATE) == S_OK);
    CHECK(ICreateTypeInfo_LayOut(classinfo) == S_OK);
    ITypeInfo *info = NULL, *fetch = NULL;
    CHECK(fetch_type(builder, &fetch) == 0);
    CHECK(ICreateTypeInfo_QueryInterface(classinfo, &infoid, (void **)&info) == S_OK && info);
    CHECK(test(dll, info, fetch) == 0);
    ITypeInfo_Release(fetch);
    ITypeInfo_Release(info);
    ICreateTypeInfo_Release(classinfo);
    CHECK(ICreateTypeLib2_SaveAllChanges(builder) == S_OK);
    CHECK(ICreateTypeLib2_Release(builder) == 0);
    ITypeLib *library = NULL;
    CHECK(load(file, REGKIND_NONE, &library) == S_OK && library);
    CHECK(ITypeLib_GetTypeInfoOfGuid(library, &clsid, &info) == S_OK && info);
    CHECK(ITypeLib_GetTypeInfoOfGuid(library, &fetchid, &fetch) == S_OK && fetch);
    ITypeLib_Release(library);
    CHECK(test(dll, info, fetch) == 0);
    ITypeInfo_Release(fetch);
    CHECK(ITypeInfo_Release(info) == 0);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n > 0 && n < MAX_PATH && GetTempFileNameW(dir, L"act", 0, file));
    CHECK(SUCCEEDED(CoInitialize(NULL)));
    int result = run(file);
    CoUninitialize();
    CHECK(DeleteFileW(file));
    if (!result)
        puts("PASS typelib_active");
    return result;
}
