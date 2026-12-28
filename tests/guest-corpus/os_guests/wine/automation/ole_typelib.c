#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oleauto.h>

#define BIND(n, result, symbol, ...)                                               \
    result(WINAPI *p##symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(p##symbol && (void *)p##symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(n)))

static const GUID libid = {0x724d1ef9, 0x6ee4, 0x41c9, {0xab, 0x10, 0x60, 0x44, 0xbc, 0x1a, 0x45, 0xdc}};
static const GUID recid = {0xb6322e88, 0x18cb, 0x46b5, {0x80, 0xd0, 0x58, 0xdd, 0xb2, 0x53, 0x59, 0x13}};
static const GUID lib2id = {0x00020411, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID info2id = {0x00020412, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

/* Two instance variables, a 32-bit Count and an owned BSTR Label.
 * The synthetic MSFT layout follows Wine 12.0-rc2 dlls/oleaut32/typelib.h.
 */
static DWORD add_name(DWORD *table, DWORD *size, DWORD href, const char *name) {
    DWORD offset = *size;
    DWORD *entry = table + offset / sizeof(DWORD);
    entry[0] = href;
    entry[1] = ~0u;
    entry[2] = (DWORD)strlen(name);
    memcpy(entry + 3, name, entry[2]);
    *size += 12 + ((entry[2] + 3) & ~3u);
    return offset;
}

static DWORD make_library(DWORD *image) {
    DWORD *dir = image + 22, *type = dir + 15 * 4;
    DWORD *ids = type + 25, *names = ids + 12;
    DWORD table_size = 0;
    image[0] = 0x5446534d;
    image[1] = 0x00010002;
    image[3] = 0x409;
    image[5] = 0x43;
    image[6] = 0x00250003;
    image[8] = 1;
    image[9] = image[15] = image[16] = image[19] = ~0u;
    image[12] = 4;
    image[13] = 22;
    image[17] = 0x20;
    image[18] = 0x80;
    for (int i = 0; i < 15; i++) {
        dir[4 * i] = dir[4 * i + 2] = ~0u;
        dir[4 * i + 3] = 0xf;
    }
    dir[0] = (DWORD)(type - image) * 4;
    dir[1] = 100;
    dir[20] = (DWORD)(ids - image) * 4;
    dir[21] = 48;
    dir[28] = (DWORD)(names - image) * 4;
    memcpy(ids, &libid, 16);
    ids[4] = ~1u;
    ids[5] = ids[11] = ~0u;
    memcpy(ids + 6, &recid, 16);
    add_name(names, &table_size, ~0u, "Demo");
    type[0] = TKIND_RECORD | (8 << 11);
    type[6] = 2 << 16;
    type[11] = 24;
    type[13] = add_name(names, &table_size, 0, "Settings");
    type[15] = type[18] = type[21] = ~0u;
    type[20] = 16;
    DWORD count = add_name(names, &table_size, 0, "Count");
    DWORD label = add_name(names, &table_size, 0, "Label");
    dir[29] = table_size;
    type[1] = dir[28] + table_size;
    const DWORD fields[] = {
        40, 20, 0x80030003, 0,     VAR_PERINSTANCE, 0, 0x10014, 0x80080008, 0, VAR_PERINSTANCE,
        8,  7,  9,          count, label,           0, 20};
    memcpy((BYTE *)image + type[1], fields, sizeof(fields));
    return type[1] + sizeof(fields);
}

static int run_probe(WCHAR *file) {
    HMODULE dll = LoadLibraryW(L"oleaut32.dll");
    CHECK(dll);
    BIND(2, BSTR, SysAllocString, const OLECHAR *);
    BIND(6, void, SysFreeString, BSTR);
    BIND(9, HRESULT, VariantClear, VARIANT *);
    BIND(161, HRESULT, LoadTypeLib, const OLECHAR *, ITypeLib **);
    BIND(162, HRESULT, LoadRegTypeLib, const GUID *, WORD, WORD, LCID, ITypeLib **);
    BIND(163, HRESULT, RegisterTypeLib, ITypeLib *, OLECHAR *, OLECHAR *);
    BIND(164, HRESULT, QueryPathOfRegTypeLib, const GUID *, WORD, WORD, LCID, BSTR *);
    BIND(165, ULONG, LHashValOfNameSys, SYSKIND, LCID, const OLECHAR *);
    BIND(166, ULONG, LHashValOfNameSysA, SYSKIND, LCID, const char *);
    BIND(183, HRESULT, LoadTypeLibEx, const OLECHAR *, REGKIND, ITypeLib **);
    BIND(186, HRESULT, UnRegisterTypeLib, const GUID *, WORD, WORD, LCID, SYSKIND);
    BIND(322, HRESULT, GetRecordInfoFromGuids, const GUID *, ULONG, ULONG, LCID, const GUID *,
         IRecordInfo **);
    BIND(323, HRESULT, GetRecordInfoFromTypeInfo, ITypeInfo *, IRecordInfo **);
    BIND(442, HRESULT, RegisterTypeLibForUser, ITypeLib *, OLECHAR *, OLECHAR *);
    BIND(443, HRESULT, UnRegisterTypeLibForUser, const GUID *, WORD, WORD, LCID, SYSKIND);
    CHECK(pLHashValOfNameSys(SYS_WIN64, 0x409, L"AddRef") == 0x10b8b5);
    CHECK(pLHashValOfNameSysA(SYS_WIN32, 0x409, "aDDref") == 0x10b8b5);
    CHECK(pLHashValOfNameSysA(SYS_MAC, 0x409, NULL) == 0);
    ITypeLib *lib = NULL;
    CHECK(pLoadTypeLib(file, &lib) == TYPE_E_CANTLOADLIBRARY && !lib);
    DWORD data[256] = {0}, size = make_library(data), written = 0;
    HANDLE h = CreateFileW(file, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    BOOL saved = WriteFile(h, data, size, &written, NULL);
    CHECK(CloseHandle(h) && saved && written == size);
    CHECK(pLoadTypeLibEx(file, REGKIND_NONE, &lib) == S_OK && lib);
    CHECK(ITypeLib_GetTypeInfoCount(lib) == 1);
    ITypeLib2 *lib2 = NULL;
    CHECK(ITypeLib_QueryInterface(lib, &lib2id, (void **)&lib2) == S_OK && lib2 == (void *)lib);
    ULONG names = 0, chars = 0;
    CHECK(ITypeLib2_GetLibStatistics(lib2, &names, &chars) == S_OK && names == 4 && chars == 22);
    ITypeLib2_Release(lib2);
    ITypeInfo *info = NULL;
    CHECK(ITypeLib_GetTypeInfoOfGuid(lib, &recid, &info) == S_OK && info);
    ITypeInfo2 *info2 = NULL;
    CHECK(ITypeInfo_QueryInterface(info, &info2id, (void **)&info2) == S_OK && info2);
    UINT index = 99;
    CHECK(ITypeInfo2_GetVarIndexOfMemId(info2, 9, &index) == S_OK && index == 1);
    CHECK(ITypeInfo2_GetVarIndexOfMemId(info2, 10, &index) == TYPE_E_ELEMENTNOTFOUND);
    ITypeInfo2_Release(info2);
    IRecordInfo *record = NULL, *registered = NULL;
    CHECK(pGetRecordInfoFromTypeInfo(info, &record) == S_OK && record);
    ITypeInfo_Release(info);
    CHECK(pRegisterTypeLibForUser(lib, file, NULL) == S_OK);
    BSTR path = NULL;
    CHECK(pQueryPathOfRegTypeLib(&libid, 3, 37, 0, &path) == S_OK && path && !wcscmp(file, path));
    pSysFreeString(path);
    CHECK(pGetRecordInfoFromGuids(&libid, 3, 37, 0, &recid, &registered) == S_OK && registered);
    CHECK(IRecordInfo_IsMatchingType(record, registered));
    IRecordInfo_Release(registered);
    CHECK(pUnRegisterTypeLibForUser(&libid, 3, 37, 0, SYS_WIN64) == S_OK);
    ITypeLib *second = NULL;
    CHECK(pLoadRegTypeLib(&libid, 3, 37, 0, &second) == TYPE_E_LIBNOTREGISTERED && !second);
    CHECK(pRegisterTypeLib(lib, file, NULL) == S_OK);
    CHECK(pLoadRegTypeLib(&libid, 3, 37, 0, &second) == S_OK && second);
    ITypeLib_Release(second);
    CHECK(pUnRegisterTypeLib(&libid, 3, 37, 0, SYS_WIN64) == S_OK);
    ITypeLib_Release(lib);
    ULONG cb = 0;
    CHECK(IRecordInfo_GetSize(record, &cb) == S_OK && cb == 16);
    void *src = IRecordInfo_RecordCreate(record), *copy = NULL;
    CHECK(src);
    VARIANT value = {0};
    V_VT(&value) = VT_I4;
    V_I4(&value) = 1234;
    CHECK(IRecordInfo_PutField(record, INVOKE_PROPERTYPUT, src, L"Count", &value) == S_OK);
    V_VT(&value) = VT_BSTR;
    V_BSTR(&value) = pSysAllocString(L"record");
    CHECK(V_BSTR(&value));
    CHECK(IRecordInfo_PutField(record, INVOKE_PROPERTYPUT, src, L"Label", &value) == S_OK);
    CHECK(pVariantClear(&value) == S_OK);
    CHECK(IRecordInfo_RecordCreateCopy(record, src, &copy) == S_OK && copy && copy != src);
    CHECK(IRecordInfo_RecordDestroy(record, src) == S_OK);
    CHECK(IRecordInfo_GetField(record, copy, L"Count", &value) == S_OK && V_VT(&value) == VT_I4 &&
          V_I4(&value) == 1234);
    CHECK(IRecordInfo_GetField(record, copy, L"missing", &value) == TYPE_E_FIELDNOTFOUND);
    CHECK(IRecordInfo_GetField(record, copy, L"Label", &value) == S_OK && V_VT(&value) == VT_BSTR);
    CHECK(IRecordInfo_RecordDestroy(record, copy) == S_OK);
    CHECK(V_BSTR(&value) && !wcscmp(V_BSTR(&value), L"record"));
    CHECK(pVariantClear(&value) == S_OK);
    IRecordInfo_Release(record);
    return 0;
}

int main(void) {
    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(dir, L"tlb", 0, file));
    int result = run_probe(file);
    CHECK(DeleteFileW(file));
    CHECK(result == 0);
    puts("PASS ole_typelib");
    return 0;
}
