#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oleauto.h>

static const GUID libid = {0x4d9537f1, 0x9275, 0x4b69, {0x91, 0x13, 0xb6, 0x35, 0x56, 0xad, 0x7b, 0x51}};
static const GUID infoid = {0x00020401, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

struct calculator {
    void **vt;
    ULONG counter;
};
static HRESULT WINAPI add(struct calculator *self, LONG n, LONG *value) {
    if (!self || !value)
        return E_POINTER;
    self->counter++;
    *value = n + 13;
    return S_OK;
}
static HRESULT WINAPI multiply(struct calculator *self, LONG n, LONG *value) {
    if (!self || !value)
        return E_POINTER;
    self->counter++;
    *value = n * 2;
    return S_OK;
}

static int define_method(ICreateTypeInfo *target, LPOLESTR name, MEMBERID id) {
    TYPEDESC scalar = {0};
    scalar.vt = VT_I4;
    ELEMDESC params[2] = {0};
    params[0].tdesc.vt = VT_I4;
    params[0].paramdesc.wParamFlags = PARAMFLAG_FIN;
    params[1].tdesc.vt = VT_PTR;
    params[1].tdesc.lptdesc = &scalar;
    params[1].paramdesc.wParamFlags = PARAMFLAG_FOUT | PARAMFLAG_FRETVAL;
    FUNCDESC func = {0};
    func.memid = id;
    func.funckind = FUNC_PUREVIRTUAL;
    func.invkind = INVOKE_FUNC;
    func.callconv = CC_STDCALL;
    func.cParams = 2;
    func.lprgelemdescParam = params;
    func.elemdescFunc.tdesc.vt = VT_HRESULT;
    CHECK(ICreateTypeInfo_AddFuncDesc(target, 0, &func) == S_OK);
    LPOLESTR names[] = {name, L"input", L"answer"};
    CHECK(ICreateTypeInfo_SetFuncAndParamNames(target, 0, names, 3) == S_OK);
    CHECK(ICreateTypeInfo_SetFuncDocString(target, 0, L"Calculate") == S_OK);
    CHECK(ICreateTypeInfo_LayOut(target) == S_OK);
    return 0;
}

static int probe(const WCHAR *filename) {
    HMODULE dll = LoadLibraryW(L"oleaut32.dll");
    CHECK(dll);
    HRESULT(WINAPI * create)(SYSKIND, LPCOLESTR, ICreateTypeLib **) =
        (void *)GetProcAddress(dll, "CreateTypeLib");
    HRESULT(WINAPI * load)(LPCOLESTR, REGKIND, ITypeLib **) = (void *)GetProcAddress(dll, "LoadTypeLibEx");
    void(WINAPI * free_string)(BSTR) = (void *)GetProcAddress(dll, "SysFreeString");
    CHECK(create && (void *)create == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(160)));
    CHECK(load && free_string);
    ICreateTypeLib *creator = NULL;
    CHECK(create(SYS_WIN32, NULL, &creator) == E_INVALIDARG);
    CHECK(create(SYS_WIN32, filename, &creator) == S_OK && creator);
    CHECK(ICreateTypeLib_SetGuid(creator, &libid) == S_OK);
    CHECK(ICreateTypeLib_SetName(creator, L"Legacy") == S_OK);
    CHECK(ICreateTypeLib_SetVersion(creator, 3, 7) == S_OK);
    CHECK(ICreateTypeLib_SetLcid(creator, 0x409) == S_OK);
    ICreateTypeInfo *base = NULL, *derived = NULL;
    CHECK(ICreateTypeLib_CreateTypeInfo(creator, L"IBase", TKIND_INTERFACE, &base) == S_OK);
    CHECK(define_method(base, L"Add", 31) == 0);
    CHECK(ICreateTypeLib_CreateTypeInfo(creator, L"IDerived", TKIND_INTERFACE, &derived) == S_OK);
    ITypeInfo *read = NULL;
    CHECK(ICreateTypeInfo_QueryInterface(base, &infoid, (void **)&read) == S_OK);
    HREFTYPE href = ~0U;
    CHECK(ICreateTypeInfo_AddRefTypeInfo(derived, read, &href) == S_OK);
    ITypeInfo_Release(read);
    CHECK(ICreateTypeInfo_AddImplType(derived, 0, href) == S_OK);
    CHECK(define_method(derived, L"Double", 40) == 0);
    ICreateTypeInfo_Release(derived);
    ICreateTypeInfo_Release(base);
    CHECK(ICreateTypeLib_SaveAllChanges(creator) == S_OK);
    ICreateTypeLib_Release(creator);
    HANDLE h = CreateFileW(filename, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    char signature[4];
    DWORD count = 0;
    CHECK(ReadFile(h, signature, 4, &count, NULL) && count == 4);
    CHECK(CloseHandle(h));
    CHECK(!memcmp(signature, "SLTG", 4));
    ITypeLib *lib = NULL;
    CHECK(load(filename, REGKIND_NONE, &lib) == S_OK && lib);
    CHECK(ITypeLib_GetTypeInfoCount(lib) == 2);
    TLIBATTR *metadata = NULL;
    CHECK(ITypeLib_GetLibAttr(lib, &metadata) == S_OK && metadata->syskind == SYS_WIN32);
    CHECK(metadata->wMajorVerNum == 3 && metadata->wMinorVerNum == 7);
    CHECK(!memcmp(&metadata->guid, &libid, sizeof(GUID)));
    ITypeLib_ReleaseTLibAttr(lib, metadata);
    ITypeInfo *info = NULL;
    CHECK(ITypeLib_GetTypeInfo(lib, 1, &info) == S_OK);
    ITypeLib_Release(lib);
    BSTR doc = NULL;
    CHECK(ITypeInfo_GetDocumentation(info, 40, NULL, &doc, NULL, NULL) == S_OK);
    CHECK(doc && !wcscmp(doc, L"Calculate"));
    free_string(doc);
    FUNCDESC *func = NULL;
    CHECK(ITypeInfo_GetFuncDesc(info, 0, &func) == S_OK);
    CHECK(func->oVft == 8 && func->memid == 40 && func->cParams == 2);
    CHECK(func->lprgelemdescParam[1].paramdesc.wParamFlags == (PARAMFLAG_FOUT | PARAMFLAG_FRETVAL));
    ITypeInfo_ReleaseFuncDesc(info, func);
    LPOLESTR names[] = {L"aDd", L"input"};
    MEMBERID ids[] = {-1, -1};
    CHECK(ITypeInfo_GetIDsOfNames(info, names, 2, ids) == S_OK && ids[0] == 31 && ids[1] == 0);
    void *vt[] = {(void *)add, (void *)multiply};
    struct calculator instance = {vt, 0};
    VARIANT in = {0}, out = {0};
    V_VT(&in) = VT_I4;
    V_I4(&in) = 29;
    DISPPARAMS args = {&in, NULL, 1, 0};
    CHECK(ITypeInfo_Invoke(info, &instance, 31, DISPATCH_METHOD, &args, &out, NULL, NULL) == S_OK);
    CHECK(V_VT(&out) == VT_I4 && V_I4(&out) == 42 && instance.counter == 1);
    CHECK(ITypeInfo_Invoke(info, &instance, 40, DISPATCH_METHOD, &args, &out, NULL, NULL) == S_OK);
    CHECK(V_VT(&out) == VT_I4 && V_I4(&out) == 58 && instance.counter == 2);
    CHECK(ITypeInfo_Invoke(info, &instance, 99, DISPATCH_METHOD, &args, &out, NULL, NULL) ==
          DISP_E_MEMBERNOTFOUND);
    CHECK(instance.counter == 2);
    ITypeInfo_Release(info);
    return 0;
}

int main(void) {
    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(dir, L"stg", 0, file));
    int result = probe(file);
    CHECK(DeleteFileW(file));
    if (!result)
        puts("PASS typelib_sltg");
    return result;
}
