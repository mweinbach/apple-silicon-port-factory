#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oleauto.h>

static const GUID libid = {0x10aa1a21, 0x5421, 0x4942, {0x8a, 0x12, 0x35, 0xf4, 0x11, 0x7d, 0xe0, 0x51}};
static const GUID infoid = {0x00020401, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

struct object {
    void **vt;
    unsigned calls, nulls;
};
static HRESULT WINAPI execute(struct object *obj, LONG mode, VARIANT *option, LONG *answer) {
    if (!obj || !answer || mode != 5 || (option && V_VT(option) != VT_I4))
        return E_INVALIDARG;
    obj->calls++;
    if (!option)
        obj->nulls++;
    *answer = mode + (option ? V_I4(option) : 37);
    return S_OK;
}

static int check_method(ITypeInfo *info) {
    FUNCDESC *f = NULL;
    CHECK(ITypeInfo_GetFuncDesc(info, 0, &f) == S_OK && f && f->cParams == 3 && f->oVft == 0);
    ELEMDESC *p = f->lprgelemdescParam;
    CHECK(p[0].tdesc.vt == VT_USERDEFINED);
    CHECK(p[1].tdesc.vt == VT_PTR && p[1].tdesc.lptdesc->vt == VT_VARIANT);
    CHECK(p[1].paramdesc.wParamFlags == 0x31 && p[1].paramdesc.pparamdescex);
    VARIANT *def = &p[1].paramdesc.pparamdescex->varDefaultValue;
    VARIANT expected = {0};
    V_VT(&expected) = VT_VARIANT;
    CHECK(!memcmp(def, &expected, sizeof(expected)));
    CHECK(p[2].tdesc.vt == VT_PTR && p[2].tdesc.lptdesc->vt == VT_USERDEFINED);
    ITypeInfo_ReleaseFuncDesc(info, f);

    void *table[] = {(void *)execute};
    struct object receiver = {table, 0, 0};
    VARIANT argv[2] = {{0}}, result = {0};
    V_VT(&argv[1]) = VT_I4;
    V_I4(&argv[1]) = 5;
    DISPPARAMS params = {&argv[1], NULL, 1, 0};
    CHECK(ITypeInfo_Invoke(info, &receiver, 9, DISPATCH_METHOD, &params, &result, NULL, NULL) == S_OK);
    CHECK(V_VT(&result) == VT_I4 && V_I4(&result) == 42 && receiver.calls == 1 && receiver.nulls == 1);
    params.rgvarg = argv;
    params.cArgs = 2;
    V_VT(&argv[0]) = VT_ERROR;
    V_ERROR(&argv[0]) = DISP_E_PARAMNOTFOUND;
    CHECK(ITypeInfo_Invoke(info, &receiver, 9, DISPATCH_METHOD, &params, &result, NULL, NULL) == S_OK);
    CHECK(V_VT(&result) == VT_I4 && V_I4(&result) == 42 && receiver.calls == 2 && receiver.nulls == 2);
    V_VT(&argv[0]) = VT_I4;
    V_I4(&argv[0]) = 18;
    CHECK(ITypeInfo_Invoke(info, &receiver, 9, DISPATCH_METHOD, &params, &result, NULL, NULL) == S_OK);
    CHECK(V_VT(&result) == VT_I4 && V_I4(&result) == 23 && receiver.calls == 3 && receiver.nulls == 2);
    params.cArgs = 0;
    CHECK(ITypeInfo_Invoke(info, &receiver, 9, DISPATCH_METHOD, &params, &result, NULL, NULL) ==
          DISP_E_BADPARAMCOUNT);
    CHECK(receiver.calls == 3);
    CHECK(ITypeInfo_GetFuncDesc(info, 0, &f) == S_OK && f &&
          f->lprgelemdescParam[0].tdesc.vt == VT_USERDEFINED);
    ITypeInfo_ReleaseFuncDesc(info, f);
    return 0;
}

static int build(ICreateTypeLib2 *builder) {
    CHECK(ICreateTypeLib2_SetName(builder, L"Optional") == S_OK);
    CHECK(ICreateTypeLib2_SetGuid(builder, &libid) == S_OK);
    ICreateTypeInfo *enumeration = NULL, *alias = NULL, *method = NULL, *application = NULL;
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"Mode", TKIND_ENUM, &enumeration) == S_OK);
    VARDESC var = {0};
    VARIANT constant = {0};
    V_VT(&constant) = VT_I4;
    V_I4(&constant) = 5;
    var.memid = 1;
    var.varkind = VAR_CONST;
    var.lpvarValue = &constant;
    var.elemdescVar.tdesc.vt = VT_I4;
    CHECK(ICreateTypeInfo_AddVarDesc(enumeration, 0, &var) == S_OK);
    CHECK(ICreateTypeInfo_SetVarName(enumeration, 0, L"DefaultMode") == S_OK);
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"Outcome", TKIND_ALIAS, &alias) == S_OK);
    ITypeInfo *mode = NULL, *outcome = NULL, *read = NULL;
    CHECK(ICreateTypeInfo_QueryInterface(enumeration, &infoid, (void **)&mode) == S_OK);
    HREFTYPE modeRef = 0;
    CHECK(ICreateTypeInfo_AddRefTypeInfo(alias, mode, &modeRef) == S_OK);
    TYPEDESC enumDesc = {0};
    enumDesc.vt = VT_USERDEFINED;
    enumDesc.hreftype = modeRef;
    CHECK(ICreateTypeInfo_SetTypeDescAlias(alias, &enumDesc) == S_OK);
    CHECK(ICreateTypeInfo_QueryInterface(alias, &infoid, (void **)&outcome) == S_OK);
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"IExecute", TKIND_INTERFACE, &method) == S_OK);
    HREFTYPE valueRef = 0;
    CHECK(ICreateTypeInfo_AddRefTypeInfo(method, mode, &modeRef) == S_OK);
    CHECK(ICreateTypeInfo_AddRefTypeInfo(method, outcome, &valueRef) == S_OK);
    TYPEDESC variant = {0}, value = {0};
    variant.vt = VT_VARIANT;
    value.vt = VT_USERDEFINED;
    value.hreftype = valueRef;
    PARAMDESCEX extra = {0};
    extra.cBytes = sizeof(extra);
    V_VT(&extra.varDefaultValue) = VT_VARIANT;
    ELEMDESC args[3] = {0};
    args[0].tdesc.vt = VT_USERDEFINED;
    args[0].tdesc.hreftype = modeRef;
    args[0].paramdesc.wParamFlags = PARAMFLAG_FIN;
    args[1].tdesc.vt = VT_PTR;
    args[1].tdesc.lptdesc = &variant;
    args[1].paramdesc.wParamFlags = PARAMFLAG_FIN | PARAMFLAG_FOPT | PARAMFLAG_FHASDEFAULT;
    args[1].paramdesc.pparamdescex = &extra;
    args[2].tdesc.vt = VT_PTR;
    args[2].tdesc.lptdesc = &value;
    args[2].paramdesc.wParamFlags = PARAMFLAG_FOUT | PARAMFLAG_FRETVAL;
    FUNCDESC fn = {0};
    fn.memid = 9;
    fn.funckind = FUNC_PUREVIRTUAL;
    fn.invkind = INVOKE_FUNC;
    fn.callconv = CC_STDCALL;
    fn.cParams = 3;
    fn.cParamsOpt = 1;
    fn.lprgelemdescParam = args;
    fn.elemdescFunc.tdesc.vt = VT_HRESULT;
    CHECK(ICreateTypeInfo_AddFuncDesc(method, 0, &fn) == S_OK);
    LPOLESTR names[] = {L"Execute", L"mode", L"option", L"answer"};
    CHECK(ICreateTypeInfo_SetFuncAndParamNames(method, 0, names, 4) == S_OK);
    CHECK(ICreateTypeInfo_QueryInterface(method, &infoid, (void **)&read) == S_OK);
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"Application", TKIND_COCLASS, &application) == S_OK);
    CHECK(ICreateTypeInfo_SetTypeFlags(application, TYPEFLAG_FAPPOBJECT) == S_OK);
    HREFTYPE methodRef;
    CHECK(ICreateTypeInfo_AddRefTypeInfo(application, read, &methodRef) == S_OK);
    CHECK(ICreateTypeInfo_AddImplType(application, 0, methodRef) == S_OK);
    CHECK(ICreateTypeInfo_SetImplTypeFlags(application, 0, IMPLTYPEFLAG_FDEFAULT) == S_OK);
    CHECK(ICreateTypeInfo_LayOut(application) == S_OK);
    CHECK(check_method(read) == 0);
    ITypeInfo_Release(read);
    ITypeInfo_Release(outcome);
    ITypeInfo_Release(mode);
    ICreateTypeInfo_Release(application);
    ICreateTypeInfo_Release(method);
    ICreateTypeInfo_Release(alias);
    ICreateTypeInfo_Release(enumeration);
    CHECK(ICreateTypeLib2_SaveAllChanges(builder) == S_OK);
    return 0;
}

static int probe(const WCHAR *path) {
    HMODULE dll = LoadLibraryW(L"oleaut32.dll");
    CHECK(dll);
    HRESULT(WINAPI * create)(SYSKIND, LPCOLESTR, ICreateTypeLib2 **) =
        (void *)GetProcAddress(dll, "CreateTypeLib2");
    HRESULT(WINAPI * load)(LPCOLESTR, REGKIND, ITypeLib **) = (void *)GetProcAddress(dll, "LoadTypeLibEx");
    CHECK(create && load);
    ICreateTypeLib2 *builder = NULL;
    CHECK(create(SYS_WIN64, path, &builder) == S_OK && builder);
    CHECK(build(builder) == 0);
    CHECK(ICreateTypeLib2_Release(builder) == 0);
    ITypeLib *lib = NULL;
    CHECK(load(path, REGKIND_NONE, &lib) == S_OK && lib);
    ITypeComp *comp = NULL;
    CHECK(ITypeLib_GetTypeComp(lib, &comp) == S_OK && comp);
    BINDPTR bind = {0};
    ITypeInfo *global = NULL, *same = NULL, *method = NULL;
    DESCKIND kind;
    CHECK(ITypeComp_Bind(comp, L"Execute", 0, INVOKE_FUNC, &global, &kind, &bind) == S_OK);
    CHECK(kind == DESCKIND_IMPLICITAPPOBJ && global && bind.lpvardesc);
    CHECK(bind.lpvardesc->varkind == VAR_STATIC && bind.lpvardesc->memid == -2);
    TYPEDESC *type = &bind.lpvardesc->elemdescVar.tdesc;
    CHECK(type->vt == VT_PTR && type->lptdesc->vt == VT_USERDEFINED);
    CHECK(ITypeInfo_GetRefTypeInfo(global, type->lptdesc->hreftype, &same) == S_OK && same == global);
    ITypeInfo_Release(same);
    ITypeInfo_ReleaseVarDesc(global, bind.lpvardesc);
    ITypeComp_Release(comp);
    CHECK(ITypeInfo_GetTypeComp(global, &comp) == S_OK);
    ITypeInfo_Release(global);
    ITypeLib_Release(lib);
    CHECK(ITypeComp_Bind(comp, L"Execute", 0, INVOKE_FUNC, &method, &kind, &bind) == S_OK);
    CHECK(kind == DESCKIND_FUNCDESC && method && bind.lpfuncdesc && bind.lpfuncdesc->memid == 9);
    ITypeInfo_ReleaseFuncDesc(method, bind.lpfuncdesc);
    ITypeComp_Release(comp);
    CHECK(check_method(method) == 0);
    CHECK(ITypeInfo_Release(method) == 0);
    return 0;
}

int main(void) {
    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n > 0 && n < MAX_PATH && GetTempFileNameW(dir, L"opt", 0, file));
    int result = probe(file);
    CHECK(DeleteFileW(file));
    if (!result)
        puts("PASS typelib_optional");
    return result;
}
