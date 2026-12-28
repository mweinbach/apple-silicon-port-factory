#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oleauto.h>

static const GUID libid = {0x34fe066c, 0xce36, 0x4677, {0x99, 0x22, 0x7f, 0x9d, 0xbe, 0x93, 0x71, 0x16}};
static const GUID recordid = {0xfa63944b, 0xf551, 0x4090, {0xb2, 0x0a, 0xff, 0x00, 0x02, 0x31, 0x56, 0x0f}};
static const GUID customid = {0xd3de832c, 0x1e31, 0x41a8, {0x82, 0x40, 0x02, 0xdd, 0x19, 0xac, 0xa5, 0x19}};
static const GUID lib2id = {0x00020411, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID info2id = {0x00020412, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID createinfo2id = {0x0002040e, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

struct calculator {
    void **vt;
    LONG increment;
    ULONG calls;
};
static HRESULT WINAPI calc(struct calculator *self, LONG value, LONG *out) {
    if (!self || !out)
        return E_POINTER;
    self->calls++;
    *out = self->increment + value;
    return S_OK;
}

static int define_types(ICreateTypeLib2 *creator, ITypeLib2 *live) {
    ICreateTypeInfo *record = NULL, *method = NULL;
    CHECK(ICreateTypeLib2_CreateTypeInfo(creator, L"Settings", TKIND_RECORD, &record) == S_OK);
    CHECK(ITypeLib2_GetTypeInfoCount(live) == 1);
    ITypeInfo *read = NULL;
    CHECK(ITypeLib2_GetTypeInfo(live, 0, &read) == S_OK && read);
    ICreateTypeInfo2 *extension = NULL;
    CHECK(ITypeInfo_QueryInterface(read, &createinfo2id, (void **)&extension) == S_OK);
    CHECK(extension == (void *)record);
    CHECK(ICreateTypeInfo_SetGuid(record, &recordid) == S_OK);
    CHECK(ICreateTypeInfo_SetVersion(record, 3, 1) == S_OK);
    CHECK(ICreateTypeInfo_SetDocString(record, L"Settings record") == S_OK);
    VARDESC field = {0};
    field.varkind = VAR_PERINSTANCE;
    field.memid = 10;
    field.elemdescVar.tdesc.vt = VT_I4;
    CHECK(ICreateTypeInfo_AddVarDesc(record, 2, &field) == TYPE_E_ELEMENTNOTFOUND);
    CHECK(ICreateTypeInfo_AddVarDesc(record, 0, &field) == S_OK);
    CHECK(ICreateTypeInfo_SetVarName(record, 0, L"Count") == S_OK);
    TYPEATTR *before = NULL, *after = NULL;
    CHECK(ITypeInfo_GetTypeAttr(read, &before) == S_OK && before->cVars == 1);
    field.memid = 11;
    field.elemdescVar.tdesc.vt = VT_BSTR;
    CHECK(ICreateTypeInfo_AddVarDesc(record, 1, &field) == S_OK);
    CHECK(ICreateTypeInfo_SetVarName(record, 1, L"Label") == S_OK);
    VARIANT attr = {0};
    V_VT(&attr) = VT_I4;
    V_I4(&attr) = 987;
    CHECK(ICreateTypeInfo2_SetVarCustData(extension, 1, &customid, &attr) == S_OK);
    CHECK(ICreateTypeInfo_LayOut(record) == S_OK);
    CHECK(ITypeInfo_GetTypeAttr(read, &after) == S_OK && after->cVars == 2 && after->cbSizeInstance == 16);
    CHECK(before->cVars == 1 && before->cbSizeInstance == 4);
    ITypeInfo_ReleaseTypeAttr(read, before);
    ITypeInfo_ReleaseTypeAttr(read, after);
    ICreateTypeInfo2_Release(extension);
    ITypeInfo_Release(read);
    ICreateTypeInfo_Release(record);

    CHECK(ICreateTypeLib2_CreateTypeInfo(creator, L"ICalculator", TKIND_INTERFACE, &method) == S_OK);
    ELEMDESC params[2] = {0};
    TYPEDESC scalar = {0};
    scalar.vt = VT_I4;
    params[0].tdesc.vt = VT_I4;
    params[0].paramdesc.wParamFlags = PARAMFLAG_FIN;
    params[1].tdesc.vt = VT_PTR;
    params[1].tdesc.lptdesc = &scalar;
    params[1].paramdesc.wParamFlags = PARAMFLAG_FOUT | PARAMFLAG_FRETVAL;
    FUNCDESC func = {0};
    func.memid = 31;
    func.funckind = FUNC_PUREVIRTUAL;
    func.invkind = INVOKE_FUNC;
    func.callconv = CC_STDCALL;
    func.cParams = 2;
    func.lprgelemdescParam = params;
    func.elemdescFunc.tdesc.vt = VT_HRESULT;
    CHECK(ICreateTypeInfo_AddFuncDesc(method, 0, &func) == S_OK);
    LPOLESTR names[] = {L"Increment", L"value", L"result"};
    CHECK(ICreateTypeInfo_SetFuncAndParamNames(method, 0, names, 3) == S_OK);
    CHECK(ICreateTypeInfo_LayOut(method) == S_OK);
    ICreateTypeInfo_Release(method);
    CHECK(ITypeLib2_GetTypeInfoCount(live) == 2);
    return 0;
}

static int run_probe(const WCHAR *filename) {
    HMODULE dll = LoadLibraryW(L"oleaut32.dll");
    CHECK(dll);
    HRESULT(WINAPI * create)(SYSKIND, LPCOLESTR, ICreateTypeLib2 **) =
        (void *)GetProcAddress(dll, "CreateTypeLib2");
    CHECK(create && (void *)create == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(180)));
    HRESULT(WINAPI * load)(LPCOLESTR, REGKIND, ITypeLib **) = (void *)GetProcAddress(dll, "LoadTypeLibEx");
    CHECK(load);
    HRESULT(WINAPI * record_from_type)(ITypeInfo *, IRecordInfo **) =
        (void *)GetProcAddress(dll, "GetRecordInfoFromTypeInfo");
    CHECK(record_from_type);
    ICreateTypeLib2 *creator = NULL;
    CHECK(create(SYS_WIN64, NULL, &creator) == E_INVALIDARG);
    CHECK(create(SYS_WIN64, filename, &creator) == S_OK && creator);
    ITypeLib2 *live = NULL;
    CHECK(ICreateTypeLib2_QueryInterface(creator, &lib2id, (void **)&live) == S_OK && live);
    CHECK(ITypeLib2_GetTypeInfoCount(live) == 0);
    CHECK(ICreateTypeLib2_SetName(creator, L"Example") == S_OK);
    CHECK(ICreateTypeLib2_SetGuid(creator, &libid) == S_OK);
    CHECK(ICreateTypeLib2_SetVersion(creator, 3, 7) == S_OK);
    CHECK(ICreateTypeLib2_SetLcid(creator, 0x409) == S_OK);
    CHECK(define_types(creator, live) == 0);
    CHECK(ICreateTypeLib2_SaveAllChanges(creator) == S_OK);
    ITypeLib2_Release(live);
    ICreateTypeLib2_Release(creator);

    ITypeLib *lib = NULL;
    CHECK(load(filename, REGKIND_NONE, &lib) == S_OK && lib);
    CHECK(ITypeLib_GetTypeInfoCount(lib) == 2);
    TLIBATTR *metadata = NULL;
    CHECK(ITypeLib_GetLibAttr(lib, &metadata) == S_OK && metadata->syskind == SYS_WIN64);
    CHECK(metadata->wMajorVerNum == 3 && metadata->wMinorVerNum == 7 && metadata->lcid == 0x409);
    CHECK(!memcmp(&metadata->guid, &libid, sizeof(GUID)));
    ITypeLib_ReleaseTLibAttr(lib, metadata);
    ITypeInfo *info = NULL;
    CHECK(ITypeLib_GetTypeInfoOfGuid(lib, &recordid, &info) == S_OK);
    ITypeInfo2 *info2 = NULL;
    CHECK(ITypeInfo_QueryInterface(info, &info2id, (void **)&info2) == S_OK);
    VARIANT value = {0};
    CHECK(ITypeInfo2_GetVarCustData(info2, 1, &customid, &value) == S_OK);
    CHECK(V_VT(&value) == VT_I4 && V_I4(&value) == 987);
    ITypeInfo2_Release(info2);
    IRecordInfo *record = NULL;
    CHECK(record_from_type(info, &record) == S_OK && record);
    ITypeInfo_Release(info);
    ULONG size = 0;
    CHECK(IRecordInfo_GetSize(record, &size) == S_OK && size == 16);
    IRecordInfo_Release(record);
    CHECK(ITypeLib_GetTypeInfo(lib, 1, &info) == S_OK);
    ITypeLib_Release(lib);
    FUNCDESC *desc = NULL;
    CHECK(ITypeInfo_GetFuncDesc(info, 0, &desc) == S_OK);
    CHECK(desc->cParams == 2 && desc->oVft == 0 && desc->memid == 31);
    CHECK(desc->lprgelemdescParam[1].tdesc.vt == VT_PTR &&
          desc->lprgelemdescParam[1].tdesc.lptdesc->vt == VT_I4);
    ITypeInfo_ReleaseFuncDesc(info, desc);
    void *vt[] = {(void *)calc};
    struct calculator object = {vt, 13, 0};
    V_I4(&value) = 29;
    DISPPARAMS parameters = {&value, NULL, 1, 0};
    VARIANT result = {0};
    CHECK(ITypeInfo_Invoke(info, &object, 31, DISPATCH_METHOD, &parameters, &result, NULL, NULL) == S_OK);
    CHECK(V_VT(&result) == VT_I4 && V_I4(&result) == 42 && object.calls == 1);
    CHECK(ITypeInfo_Invoke(info, &object, 99, DISPATCH_METHOD, &parameters, &result, NULL, NULL) ==
          DISP_E_MEMBERNOTFOUND);
    CHECK(object.calls == 1);
    ITypeInfo_Release(info);
    return 0;
}

int main(void) {
    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(dir, L"tlb", 0, file));
    int result = run_probe(file);
    CHECK(DeleteFileW(file));
    CHECK(result == 0);
    puts("PASS typelib_create");
    return 0;
}
