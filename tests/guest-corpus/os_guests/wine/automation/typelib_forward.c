#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oleauto.h>

static const GUID libid = {0x2c5b07ba, 0xc133, 0x403d, {0xa1, 0x98, 0x22, 0xb2, 0x10, 0xf4, 0x25, 0xf9}};
static const GUID lib2id = {0x00020411, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID dispid = {0x00020400, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID nullid = {0};

struct receiver {
    IDispatch iface;
    ULONG refs, calls;
    BOOL denied;
    LONG value;
    UINT *last;
};

static ULONG WINAPI retain(IDispatch *obj) {
    return ++((struct receiver *)obj)->refs;
}

static ULONG WINAPI release(IDispatch *obj) {
    return --((struct receiver *)obj)->refs;
}

static HRESULT WINAPI query(IDispatch *obj, REFIID iid, void **out) {
    if (!out || !iid)
        return E_POINTER;
    *out = NULL;
    if (((struct receiver *)obj)->denied || memcmp(iid, &dispid, sizeof(GUID)))
        return E_NOINTERFACE;
    *out = obj;
    retain(obj);
    return S_OK;
}

static HRESULT WINAPI invoke(IDispatch *obj, DISPID id, REFIID iid, LCID lcid, WORD flags, DISPPARAMS *args,
                             VARIANT *result, EXCEPINFO *ex, UINT *last) {
    struct receiver *self = (struct receiver *)obj;
    self->calls++;
    if (!iid || memcmp(iid, &nullid, sizeof(GUID)) || lcid != LOCALE_USER_DEFAULT)
        return DISP_E_UNKNOWNINTERFACE;
    if (self->refs != 2 || last != self->last || !args)
        return E_UNEXPECTED;
    if (id == 13 && flags == DISPATCH_METHOD) {
        if (!last || !ex)
            return E_POINTER;
        *last = 17;
        ex->wCode = 29;
        return DISP_E_TYPEMISMATCH;
    }
    if (id == 12 && flags == DISPATCH_PROPERTYPUT) {
        if (args->cArgs != 1 || args->cNamedArgs != 1 || !args->rgvarg || !args->rgdispidNamedArgs ||
            *args->rgdispidNamedArgs != DISPID_PROPERTYPUT || V_VT(args->rgvarg) != VT_I4)
            return E_INVALIDARG;
        self->value = V_I4(args->rgvarg);
        return S_OK;
    }
    if (!result || args->cArgs)
        return DISP_E_BADPARAMCOUNT;
    if ((id == 11 && flags == DISPATCH_METHOD) || (id == 12 && flags == DISPATCH_PROPERTYGET)) {
        V_VT(result) = VT_I4;
        V_I4(result) = id == 11 ? 42 : self->value;
        return S_OK;
    }
    return DISP_E_MEMBERNOTFOUND;
}

static int check_calls(ITypeInfo *info) {
    static IDispatchVtbl table = {query, retain, release, NULL, NULL, NULL, invoke};
    UINT last = 0;
    struct receiver obj = {{&table}, 1, 0, TRUE, 0, &last};
    DISPPARAMS params = {0};
    EXCEPINFO ex = {0};
    VARIANT result = {0};
    CHECK(ITypeInfo_Invoke(info, &obj, 11, DISPATCH_METHOD, &params, &result, &ex, &last) == E_NOINTERFACE);
    CHECK(obj.refs == 1 && obj.calls == 0);
    obj.denied = FALSE;
    CHECK(ITypeInfo_Invoke(info, &obj, 11, DISPATCH_METHOD, &params, &result, &ex, &last) == S_OK);
    CHECK(obj.refs == 1 && obj.calls == 1 && V_VT(&result) == VT_I4 && V_I4(&result) == 42);
    V_I4(&result) = 75;
    DISPID key = DISPID_PROPERTYPUT;
    DISPPARAMS put = {&result, &key, 1, 1};
    CHECK(ITypeInfo_Invoke(info, &obj, 12, DISPATCH_PROPERTYPUT, &put, NULL, NULL, &last) == S_OK);
    CHECK(obj.refs == 1 && obj.calls == 2 && obj.value == 75);
    V_I4(&result) = 0;
    CHECK(ITypeInfo_Invoke(info, &obj, 12, DISPATCH_PROPERTYGET, &params, &result, &ex, &last) == S_OK);
    CHECK(obj.refs == 1 && obj.calls == 3 && V_VT(&result) == VT_I4 && V_I4(&result) == 75);
    CHECK(ITypeInfo_Invoke(info, &obj, 13, DISPATCH_METHOD, &params, &result, &ex, &last) ==
          DISP_E_TYPEMISMATCH);
    CHECK(obj.refs == 1 && obj.calls == 4 && ex.wCode == 29 && last == 17);
    CHECK(ITypeInfo_Invoke(info, &obj, 99, DISPATCH_METHOD, &params, &result, &ex, &last) ==
          DISP_E_MEMBERNOTFOUND);
    CHECK(obj.refs == 1 && obj.calls == 4);
    return 0;
}

static int probe(const WCHAR *file) {
    HMODULE dll = LoadLibraryW(L"oleaut32.dll");
    CHECK(dll);
    HRESULT(WINAPI * create)(SYSKIND, LPCOLESTR, ICreateTypeLib2 **) =
        (void *)GetProcAddress(dll, "CreateTypeLib2");
    HRESULT(WINAPI * load)(LPCOLESTR, REGKIND, ITypeLib **) = (void *)GetProcAddress(dll, "LoadTypeLibEx");
    CHECK(create && load);
    ICreateTypeLib2 *builder = NULL;
    CHECK(create(SYS_WIN64, file, &builder) == S_OK);
    CHECK(ICreateTypeLib2_SetName(builder, L"Calls") == S_OK);
    CHECK(ICreateTypeLib2_SetGuid(builder, &libid) == S_OK);
    CHECK(ICreateTypeLib2_SetVersion(builder, 2, 3) == S_OK);
    ICreateTypeInfo *d = NULL;
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"ICalls", TKIND_DISPATCH, &d) == S_OK);
    FUNCDESC f = {0};
    f.funckind = FUNC_DISPATCH;
    f.invkind = INVOKE_FUNC;
    f.callconv = CC_STDCALL;
    f.elemdescFunc.tdesc.vt = VT_I4;
    LPOLESTR names[] = {L"Value", L"Fail"};
    for (UINT i = 0; i < 2; i++) {
        f.memid = i ? 13 : 11;
        CHECK(ICreateTypeInfo_AddFuncDesc(d, i, &f) == S_OK);
        CHECK(ICreateTypeInfo_SetFuncAndParamNames(d, i, names + i, 1) == S_OK);
    }
    VARDESC field = {0};
    field.memid = 12;
    field.varkind = VAR_DISPATCH;
    field.elemdescVar.tdesc.vt = VT_I4;
    CHECK(ICreateTypeInfo_AddVarDesc(d, 0, &field) == S_OK);
    CHECK(ICreateTypeInfo_SetVarName(d, 0, L"Count") == S_OK);
    CHECK(ICreateTypeInfo_LayOut(d) == S_OK);
    ICreateTypeInfo_Release(d);
    ITypeLib2 *live = NULL;
    CHECK(ICreateTypeLib2_QueryInterface(builder, &lib2id, (void **)&live) == S_OK);
    ITypeInfo *info = NULL;
    CHECK(ITypeLib2_GetTypeInfo(live, 0, &info) == S_OK && info);
    CHECK(check_calls(info) == 0);
    ITypeInfo_Release(info);
    ITypeLib2_Release(live);
    CHECK(ICreateTypeLib2_SaveAllChanges(builder) == S_OK);
    ITypeLib *first = NULL, *second = NULL;
    CHECK(load(file, REGKIND_NONE, &first) == S_OK && first);
    WCHAR alias[MAX_PATH + 3];
    wcscpy(alias, file);
    wcscat(alias, L"\\1");
    CHECK(load(alias, REGKIND_NONE, &second) == S_OK && second == first);
    ITypeLib_Release(second);
    CHECK(ITypeLib_GetTypeInfo(first, 0, &info) == S_OK);
    ITypeLib_Release(first);
    CHECK(ICreateTypeLib2_SetVersion(builder, 4, 5) == S_OK);
    CHECK(ICreateTypeLib2_SaveAllChanges(builder) == S_OK);
    ICreateTypeLib2_Release(builder);
    CHECK(load(file, REGKIND_NONE, &second) == S_OK && second == first);
    TLIBATTR *attr = NULL;
    CHECK(ITypeLib_GetLibAttr(second, &attr) == S_OK && attr->wMajorVerNum == 2 && attr->wMinorVerNum == 3);
    ITypeLib_ReleaseTLibAttr(second, attr);
    ITypeLib_Release(second);
    CHECK(check_calls(info) == 0);
    ITypeInfo_Release(info);
    CHECK(load(file, REGKIND_NONE, &second) == S_OK && second);
    CHECK(ITypeLib_GetLibAttr(second, &attr) == S_OK && attr->wMajorVerNum == 4 && attr->wMinorVerNum == 5);
    ITypeLib_ReleaseTLibAttr(second, attr);
    CHECK(ITypeLib_Release(second) == 0);
    return 0;
}

int main(void) {
    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(dir, L"fwd", 0, file));
    int result = probe(file);
    CHECK(DeleteFileW(file));
    if (!result)
        puts("PASS typelib_forward");
    return result;
}
