#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oleauto.h>

static const GUID libid = {0x46c6869a, 0xa1c8, 0x4265, {0x9d, 0x37, 0x9f, 0xdc, 0xd1, 0xb5, 0xe7, 0x65}};
static const GUID rid = {0xc402a114, 0xcaa0, 0x4a95, {0x90, 0x68, 0xcd, 0xa7, 0x02, 0xef, 0x41, 0x88}};
static const GUID lib2id = {0x00020411, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID infoid = {0x00020401, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

static HRESULT(WINAPI *create)(SYSKIND, LPCOLESTR, ICreateTypeLib2 **);
static HRESULT(WINAPI *load)(LPCOLESTR, REGKIND, ITypeLib **);
static HRESULT(WINAPI *record_info)(ITypeInfo *, IRecordInfo **);
static BSTR(WINAPI *allocate)(const OLECHAR *, UINT);
static void(WINAPI *release_string)(BSTR);
static HRESULT(WINAPI *clear)(VARIANT *);
static HRESULT(WINAPI *access_data)(SAFEARRAY *, void **);
static HRESULT(WINAPI *unaccess_data)(SAFEARRAY *);

static int live_metadata(ICreateTypeLib2 *builder, ITypeLib2 *live) {
    ICreateTypeInfo *obsolete = NULL;
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"Discard", TKIND_RECORD, &obsolete) == S_OK);
    CHECK(ICreateTypeLib2_DeleteTypeInfo(builder, L"discard") == TYPE_E_INVALIDSTATE);
    CHECK(ICreateTypeInfo_SetSchema(obsolete, L"Schema") == S_OK);
    IDLDESC idl = {0};
    idl.wIDLFlags = IDLFLAG_FIN;
    CHECK(ICreateTypeInfo_SetTypeIdldesc(obsolete, &idl) == S_OK);
    VARDESC var = {0};
    var.varkind = VAR_PERINSTANCE;
    var.memid = 81;
    var.lpstrSchema = L"Column";
    var.elemdescVar.tdesc.vt = VT_I4;
    var.elemdescVar.idldesc.wIDLFlags = IDLFLAG_FOUT;
    CHECK(ICreateTypeInfo_AddVarDesc(obsolete, 0, &var) == S_OK);
    CHECK(ICreateTypeInfo_SetVarName(obsolete, 0, L"Value") == S_OK);
    ITypeInfo *read = NULL;
    CHECK(ICreateTypeInfo_QueryInterface(obsolete, &infoid, (void **)&read) == S_OK);
    TYPEATTR *a = NULL;
    VARDESC *d = NULL;
    CHECK(ITypeInfo_GetTypeAttr(read, &a) == S_OK && a);
    CHECK(ITypeInfo_GetVarDesc(read, 0, &d) == S_OK && d);
    CHECK(ICreateTypeInfo_SetSchema(obsolete, L"Updated") == S_OK);
    CHECK(a->lpstrSchema && !wcscmp(a->lpstrSchema, L"Schema") && a->idldescType.wIDLFlags == IDLFLAG_FIN);
    CHECK(d->lpstrSchema && !wcscmp(d->lpstrSchema, L"Column") &&
          d->elemdescVar.idldesc.wIDLFlags == IDLFLAG_FOUT);
    ITypeInfo_ReleaseTypeAttr(read, a);
    ITypeInfo_ReleaseVarDesc(read, d);
    ITypeInfo_Release(read);
    ICreateTypeInfo_Release(obsolete);
    ICreateTypeInfo *method = NULL;
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"Transient", TKIND_INTERFACE, &method) == S_OK);
    FUNCDESC f = {0};
    SCODE codes[] = {E_ACCESSDENIED, S_FALSE};
    f.memid = 42;
    f.funckind = FUNC_PUREVIRTUAL;
    f.invkind = INVOKE_FUNC;
    f.callconv = CC_STDCALL;
    f.elemdescFunc.tdesc.vt = VT_HRESULT;
    f.cScodes = 2;
    f.lprgscode = codes;
    CHECK(ICreateTypeInfo_AddFuncDesc(method, 0, &f) == S_OK);
    LPOLESTR names[] = {L"Run"};
    CHECK(ICreateTypeInfo_SetFuncAndParamNames(method, 0, names, 1) == S_OK);
    OLECHAR seq[] = {1, 0, 3};
    BSTR mops = allocate(seq, 3);
    CHECK(mops && ICreateTypeInfo_SetMops(method, 0, mops) == S_OK);
    release_string(mops);
    codes[0] = 0;
    CHECK(ICreateTypeInfo_QueryInterface(method, &infoid, (void **)&read) == S_OK);
    mops = NULL;
    CHECK(ITypeInfo_GetMops(read, 42, &mops) == S_OK && mops && !memcmp(mops, seq, sizeof(seq)));
    release_string(mops);
    FUNCDESC *actual = NULL;
    CHECK(ITypeInfo_GetFuncDesc(read, 0, &actual) == S_OK && actual && actual->cScodes == 2);
    CHECK(actual->lprgscode && actual->lprgscode[0] == E_ACCESSDENIED && actual->lprgscode[1] == S_FALSE);
    ITypeInfo_ReleaseFuncDesc(read, actual);
    CHECK(ICreateTypeLib2_SaveAllChanges(builder) == E_NOTIMPL);
    ITypeInfo_Release(read);
    ICreateTypeInfo_Release(method);
    CHECK(ITypeLib2_GetTypeInfoCount(live) == 2);
    CHECK(ICreateTypeLib2_DeleteTypeInfo(builder, L"discard") == S_OK);
    CHECK(ITypeLib2_GetTypeInfoCount(live) == 1);
    CHECK(ITypeLib2_GetTypeInfo(live, 0, &read) == S_OK);
    BSTR after = NULL;
    CHECK(ITypeInfo_GetMops(read, 42, &after) == S_OK && after && !memcmp(after, seq, sizeof(seq)));
    release_string(after);
    ITypeInfo_Release(read);
    CHECK(ICreateTypeLib2_DeleteTypeInfo(builder, L"Transient") == S_OK);
    CHECK(ICreateTypeLib2_DeleteTypeInfo(builder, L"Transient") == TYPE_E_ELEMENTNOTFOUND);
    CHECK(ITypeLib2_GetTypeInfoCount(live) == 0);
    return 0;
}

static int define_payload(ICreateTypeLib2 *builder) {
    ICreateTypeInfo *record = NULL;
    CHECK(ICreateTypeLib2_CreateTypeInfo(builder, L"Payload", TKIND_RECORD, &record) == S_OK);
    CHECK(ICreateTypeInfo_SetGuid(record, &rid) == S_OK);
    ARRAYDESC entries = {0};
    entries.tdescElem.vt = VT_I4;
    entries.cDims = 1;
    entries.rgbounds[0].cElements = 4;
    VARDESC field = {0};
    field.varkind = VAR_PERINSTANCE;
    field.memid = 91;
    field.elemdescVar.tdesc.vt = VT_CARRAY;
    field.elemdescVar.tdesc.lpadesc = &entries;
    CHECK(ICreateTypeInfo_AddVarDesc(record, 0, &field) == S_OK);
    CHECK(ICreateTypeInfo_SetVarName(record, 0, L"Entries") == S_OK);
    field.memid = 92;
    field.elemdescVar.tdesc.lpadesc = NULL;
    field.elemdescVar.tdesc.vt = VT_I4;
    CHECK(ICreateTypeInfo_AddVarDesc(record, 1, &field) == S_OK);
    CHECK(ICreateTypeInfo_SetVarName(record, 1, L"Count") == S_OK);
    CHECK(ICreateTypeInfo_LayOut(record) == S_OK);
    ICreateTypeInfo_Release(record);
    return 0;
}

static int check_payload(ITypeInfo *info) {
    IRecordInfo *rec = NULL;
    CHECK(record_info(info, &rec) == S_OK && rec);
    ULONG size = 0;
    CHECK(IRecordInfo_GetSize(rec, &size) == S_OK && size == 20);
    unsigned char bytes[22] = {0};
    LONG init[] = {2, 3, 5, 7, 4};
    bytes[0] = bytes[21] = 0xaa;
    void *data = bytes + 1;
    memcpy(data, init, sizeof(init));
    VARIANT result = {0};
    CHECK(IRecordInfo_GetField(rec, data, L"Entries", &result) == S_OK);
    CHECK(V_VT(&result) == (VT_ARRAY | VT_I4) && V_ARRAY(&result));
    LONG *values = NULL;
    CHECK(access_data(V_ARRAY(&result), (void **)&values) == S_OK && values && !memcmp(values, init, 16));
    values[0] = 113;
    CHECK(unaccess_data(V_ARRAY(&result)) == S_OK);
    CHECK(!memcmp(data, init, sizeof(init)));
    CHECK(IRecordInfo_PutFieldNoCopy(rec, INVOKE_PROPERTYPUT, data, L"Entries", &result) == E_NOTIMPL);
    CHECK(IRecordInfo_PutField(rec, INVOKE_PROPERTYPUT, data, L"Entries", &result) == S_OK);
    init[0] = 113;
    CHECK(!memcmp(data, init, sizeof(init)));
    CHECK(clear(&result) == S_OK);
    DISPPARAMS params = {0};
    CHECK(ITypeInfo_Invoke(info, data, 92, DISPATCH_PROPERTYGET, &params, &result, NULL, NULL) == S_OK);
    CHECK(V_VT(&result) == VT_I4 && V_I4(&result) == 4);
    V_I4(&result) = 7;
    params.rgvarg = &result;
    params.cArgs = 1;
    CHECK(ITypeInfo_Invoke(info, data, 92, DISPATCH_PROPERTYPUT, &params, NULL, NULL, NULL) ==
          DISP_E_PARAMNOTFOUND);
    DISPID id = DISPID_PROPERTYPUT;
    params.rgdispidNamedArgs = &id;
    params.cNamedArgs = 1;
    CHECK(ITypeInfo_Invoke(info, data, 92, DISPATCH_PROPERTYPUT, &params, NULL, NULL, NULL) == S_OK);
    init[4] = 7;
    CHECK(!memcmp(data, init, sizeof(init)));
    CHECK(bytes[0] == 0xaa && bytes[21] == 0xaa);
    IRecordInfo_Release(rec);
    return 0;
}

static int check_reload(const WCHAR *file) {
    ITypeLib *lib = NULL;
    CHECK(load(file, REGKIND_NONE, &lib) == S_OK && lib);
    CHECK(ITypeLib_GetTypeInfoCount(lib) == 1);
    ITypeInfo *info = NULL;
    CHECK(ITypeLib_GetTypeInfoOfGuid(lib, &rid, &info) == S_OK);
    ITypeLib_Release(lib);
    CHECK(check_payload(info) == 0);
    ITypeInfo_Release(info);
    return 0;
}

static void put16(BYTE *dst, WORD value) {
    memcpy(dst, &value, 2);
}
static void put32(BYTE *dst, DWORD value) {
    memcpy(dst, &value, 4);
}

static int check_ne(const WCHAR *filename) {
    static BYTE ne[32768], packed[40000];
    HANDLE h = CreateFileW(filename, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD count = 0;
    CHECK(ReadFile(h, ne + 256, sizeof(ne) - 256, &count, NULL) && count > 100 && count < sizeof(ne) - 256);
    CHECK(CloseHandle(h));
    memcpy(ne, "MZ", 2);
    put32(ne + 0x3c, 0x40);
    memcpy(ne + 0x40, "NE", 2);
    put16(ne + 0x64, 0x40);
    put16(ne + 0x66, 0x60);
    put16(ne + 0x82, 24);
    put16(ne + 0x84, 1);
    put16(ne + 0x8a, 256);
    put16(ne + 0x8c, (WORD)count);
    put16(ne + 0x90, 0x8042);
    memcpy(ne + 0x98, "\x07TYPELIB", 8);
    DWORD total = count + 256;
    memcpy(packed,
           "SZDD\x88\xf0\x27\x33"
           "Al",
           10);
    put32(packed + 10, total);
    DWORD end = 14;
    for (DWORD i = 0; i < total; i++) {
        if (!(i % 8))
            packed[end++] = 0xff;
        packed[end++] = ne[i];
    }
    WCHAR selected[MAX_PATH + 4];
    wcscpy(selected, filename);
    wcscat(selected, L"\\66");
    for (int mode = 0; mode < 2; mode++) {
        h = CreateFileW(filename, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        CHECK(h != INVALID_HANDLE_VALUE);
        DWORD written = 0, size = mode ? end : total;
        CHECK(WriteFile(h, mode ? packed : ne, size, &written, NULL) && written == size);
        CHECK(CloseHandle(h));
        ITypeLib *bad = (void *)1;
        CHECK(load(filename, REGKIND_NONE, &bad) == TYPE_E_CANTLOADLIBRARY && !bad);
        CHECK(check_reload(selected) == 0);
    }
    return 0;
}

static int probe(const WCHAR *file) {
    HMODULE dll = LoadLibraryW(L"oleaut32.dll");
    CHECK(dll);
    create = (void *)GetProcAddress(dll, "CreateTypeLib2");
    load = (void *)GetProcAddress(dll, "LoadTypeLibEx");
    record_info = (void *)GetProcAddress(dll, "GetRecordInfoFromTypeInfo");
    allocate = (void *)GetProcAddress(dll, "SysAllocStringLen");
    release_string = (void *)GetProcAddress(dll, "SysFreeString");
    clear = (void *)GetProcAddress(dll, "VariantClear");
    access_data = (void *)GetProcAddress(dll, "SafeArrayAccessData");
    unaccess_data = (void *)GetProcAddress(dll, "SafeArrayUnaccessData");
    CHECK(create && load && record_info && allocate && release_string && clear && access_data &&
          unaccess_data);
    ICreateTypeLib2 *builder = NULL;
    CHECK(create(SYS_WIN64, file, &builder) == S_OK && builder);
    CHECK(ICreateTypeLib2_SetGuid(builder, &libid) == S_OK);
    CHECK(ICreateTypeLib2_SetName(builder, L"Editor") == S_OK);
    ITypeLib2 *live = NULL;
    CHECK(ICreateTypeLib2_QueryInterface(builder, &lib2id, (void **)&live) == S_OK);
    CHECK(live_metadata(builder, live) == 0);
    CHECK(define_payload(builder) == 0);
    ITypeInfo *info = NULL;
    CHECK(ITypeLib2_GetTypeInfo(live, 0, &info) == S_OK);
    CHECK(check_payload(info) == 0);
    ITypeInfo_Release(info);
    CHECK(ICreateTypeLib2_SaveAllChanges(builder) == S_OK);
    ITypeLib2_Release(live);
    ICreateTypeLib2_Release(builder);
    CHECK(check_reload(file) == 0);
    CHECK(check_ne(file) == 0);
    return 0;
}

int main(void) {
    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n > 0 && n < MAX_PATH && GetTempFileNameW(dir, L"edt", 0, file));
    int result = probe(file);
    CHECK(DeleteFileW(file));
    if (!result)
        puts("PASS typelib_edit");
    return result;
}
