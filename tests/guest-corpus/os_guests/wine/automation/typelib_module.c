#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oleauto.h>

static const GUID libid = {0x2f9707fc, 0xf38a, 0x4c41, {0xa3, 0x6c, 0x95, 0x2d, 0xc6, 0x5d, 0xa5, 0x6a}};
static const GUID modid = {0x6b48bb21, 0xc72e, 0x45bd, {0x84, 0xa6, 0x71, 0xcf, 0x00, 0x86, 0x07, 0xac}};
static const GUID infoid = {0x00020401, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static BSTR(WINAPI *allocate)(const OLECHAR *, UINT);
static void(WINAPI *release_string)(BSTR);
typedef UINT(WINAPI *sys_string_len)(BSTR);

static int check_entries(ITypeInfo *info) {
    TYPEATTR *type = NULL;
    CHECK(ITypeInfo_GetTypeAttr(info, &type) == S_OK && type && type->typekind == TKIND_MODULE &&
          type->cFuncs == 2);
    ITypeInfo_ReleaseTypeAttr(info, type);
    BSTR text = allocate(L"a\0bc", 4);
    CHECK(text);
    for (UINT i = 0; i < 2; i++) {
        FUNCDESC *desc = NULL;
        CHECK(ITypeInfo_GetFuncDesc(info, i, &desc) == S_OK && desc && desc->funckind == FUNC_STATIC);
        CHECK(desc->memid == (MEMBERID)(20 + i * 2) && desc->cParams == 1 &&
              desc->lprgelemdescParam->tdesc.vt == VT_BSTR);
        MEMBERID id = desc->memid;
        ITypeInfo_ReleaseFuncDesc(info, desc);
        BSTR dll = (void *)1, name = (void *)1;
        WORD ordinal = 0;
        CHECK(ITypeInfo_GetDllEntry(info, id, INVOKE_PROPERTYGET, &dll, &name, &ordinal) ==
              TYPE_E_ELEMENTNOTFOUND);
        CHECK(!dll && !name && !ordinal);
        CHECK(ITypeInfo_GetDllEntry(info, id, INVOKE_FUNC, &dll, &name, &ordinal) == S_OK);
        CHECK(dll && !lstrcmpW(dll, L"oleaut32.dll"));
        if (i == 0)
            CHECK(name && !lstrcmpW(name, L"SysStringLen") && ordinal == 0xffff);
        else
            CHECK(!name && ordinal == 7);
        release_string(dll);
        release_string(name);
        void *address = NULL;
        CHECK(ITypeInfo_AddressOfMember(info, id, INVOKE_FUNC, &address) == S_OK && address);
        CHECK(((sys_string_len)address)(text) == 4);
    }
    release_string(text);
    return 0;
}

static int probe(const WCHAR *path) {
    HMODULE dll = LoadLibraryW(L"oleaut32.dll");
    CHECK(dll);
    HRESULT(WINAPI * create)(SYSKIND, LPCOLESTR, ICreateTypeLib2 **) =
        (void *)GetProcAddress(dll, "CreateTypeLib2");
    HRESULT(WINAPI * load)(LPCOLESTR, REGKIND, ITypeLib **) = (void *)GetProcAddress(dll, "LoadTypeLibEx");
    allocate = (void *)GetProcAddress(dll, "SysAllocStringLen");
    release_string = (void *)GetProcAddress(dll, "SysFreeString");
    CHECK(create && load && allocate && release_string);
    ICreateTypeLib2 *builder = NULL;
    CHECK(create(SYS_WIN64, path, &builder) == S_OK && builder);
    CHECK(ICreateTypeLib2_SetName(builder, L"Lengths") == S_OK);
    CHECK(ICreateTypeLib2_SetGuid(builder, &libid) == S_OK);
    ICreateTypeInfo *discard = NULL, *module = NULL;
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"Discard", TKIND_ENUM, &discard) == S_OK);
    ICreateTypeInfo_Release(discard);
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"StringTools", TKIND_MODULE, &module) == S_OK);
    CHECK(ICreateTypeInfo_SetGuid(module, &modid) == S_OK);
    ITypeInfo *info = NULL;
    CHECK(ICreateTypeInfo_QueryInterface(module, &infoid, (void **)&info) == S_OK);
    UINT index = 9;
    CHECK(ITypeInfo_GetContainingTypeLib(info, NULL, &index) == S_OK && index == 1);
    CHECK(ICreateTypeLib2_DeleteTypeInfo(builder, L"Discard") == S_OK);
    ITypeLib *parent = NULL;
    CHECK(ITypeInfo_GetContainingTypeLib(info, &parent, &index) == S_OK && parent && index == 0);
    ITypeInfo *same = NULL;
    CHECK(ITypeLib_GetTypeInfo(parent, 0, &same) == S_OK && same == info);
    ITypeInfo_Release(same);
    ITypeLib_Release(parent);
    for (UINT i = 0; i < 2; i++) {
        ELEMDESC parameter = {0};
        parameter.tdesc.vt = VT_BSTR;
        parameter.paramdesc.wParamFlags = PARAMFLAG_FIN;
        FUNCDESC method = {0};
        method.memid = 20 + i * 2;
        method.funckind = FUNC_STATIC;
        method.invkind = INVOKE_FUNC;
        method.callconv = CC_STDCALL;
        method.cParams = 1;
        method.lprgelemdescParam = &parameter;
        method.elemdescFunc.tdesc.vt = VT_UI4;
        CHECK(ICreateTypeInfo_AddFuncDesc(module, i, &method) == S_OK);
        LPOLESTR names[] = {i ? L"ByNumber" : L"ByName", L"text"};
        CHECK(ICreateTypeInfo_SetFuncAndParamNames(module, i, names, 2) == S_OK);
        CHECK(ICreateTypeInfo_DefineFuncAsDllEntry(module, i, L"oleaut32.dll",
                                                   i ? MAKEINTRESOURCEW(7) : L"SysStringLen") == S_OK);
    }
    CHECK(ICreateTypeInfo_LayOut(module) == S_OK);
    CHECK(check_entries(info) == 0);
    CHECK(ICreateTypeLib2_SaveAllChanges(builder) == S_OK);
    ITypeInfo_Release(info);
    ICreateTypeInfo_Release(module);
    CHECK(ICreateTypeLib2_Release(builder) == 0);
    ITypeLib *loaded = NULL;
    CHECK(load(path, REGKIND_NONE, &loaded) == S_OK && loaded);
    CHECK(ITypeLib_GetTypeInfoOfGuid(loaded, &modid, &info) == S_OK);
    ITypeLib_Release(loaded);
    CHECK(check_entries(info) == 0);
    CHECK(ITypeInfo_Release(info) == 0);
    return 0;
}

int main(void) {
    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n > 0 && n < MAX_PATH && GetTempFileNameW(dir, L"mdl", 0, file));
    int result = probe(file);
    CHECK(DeleteFileW(file));
    if (!result)
        puts("PASS typelib_module");
    return result;
}
