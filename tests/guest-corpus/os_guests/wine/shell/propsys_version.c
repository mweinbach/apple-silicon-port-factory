// A data-only, synthetic PE version block. Never executed or loaded.
// Verifies shell and property store views of the same temporary file.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <propsys.h>
#include <shobjidl.h>
#define LOAD(dll, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(dll, #sym); \
    CHECK(p##sym)
static const IID iid_store = {0x886d8eeb, 0x8cf2, 0x4446, {0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99}};
static const IID iid_item = {0x7e9fb0d3, 0x919f, 0x4307, {0xab, 0x2e, 0x9b, 0x18, 0x60, 0x31, 0x0c, 0x93}};
static BYTE image[0x600];
static unsigned offset;
static void set16(unsigned at, WORD v) {
    memcpy(image + at, &v, 2);
}
static void set32(unsigned at, DWORD v) {
    memcpy(image + at, &v, 4);
}
static void align4(void) {
    offset = (offset + 3) & ~3u;
}
static unsigned begin(const WCHAR *name, WORD count, WORD type) {
    align4();
    unsigned start = offset;
    set16(start + 2, count);
    set16(start + 4, type);
    offset += 6;
    unsigned bytes = (unsigned)(wcslen(name) + 1) * 2;
    memcpy(image + offset, name, bytes);
    offset += bytes;
    align4();
    return start;
}
static void finish(unsigned at) {
    set16(at, (WORD)(offset - at));
}
static void field(const WCHAR *name, const WCHAR *value) {
    unsigned n = (unsigned)wcslen(value) + 1;
    unsigned at = begin(name, (WORD)n, 1);
    memcpy(image + offset, value, n * 2);
    offset += n * 2;
    finish(at);
}
static void fixture(void) {
    set16(0, 0x5a4d);
    set32(0x3c, 0x80);
    set32(0x80, 0x4550);
    set16(0x84, 0x8664);
    set16(0x86, 1);
    set16(0x94, 0xf0);
    set16(0x96, 0x2022);
    set16(0x98, 0x20b);
    set32(0xb8, 0x1000);
    set32(0xbc, 0x200);
    set32(0xd0, 0x2000);
    set32(0xd4, 0x200);
    set32(0x104, 16);
    set32(0x118, 0x1000);
    set32(0x11c, 0x400);
    memcpy(image + 0x188, ".rsrc", 5);
    set32(0x190, 0x400);
    set32(0x194, 0x1000);
    set32(0x198, 0x400);
    set32(0x19c, 0x200);
    set32(0x1ac, 0x40000040);
    set16(0x20e, 1);
    set32(0x210, 16);
    set32(0x214, 0x80000018);
    set16(0x226, 1);
    set32(0x228, 1);
    set32(0x22c, 0x80000030);
    set16(0x23e, 1);
    set32(0x240, 0x409);
    set32(0x244, 0x48);
    set32(0x248, 0x1080);
    offset = 0x280;
    unsigned root = begin(L"VS_VERSION_INFO", 52, 0);
    set32(offset, 0xfeef04bd);
    set32(offset + 4, 0x10000);
    offset += 52;
    unsigned vars = begin(L"VarFileInfo", 0, 1);
    unsigned pair = begin(L"Translation", 8, 0);
    set32(offset, 0x04b0040c);
    set32(offset + 4, 0x04b00409);
    offset += 8;
    finish(pair);
    finish(vars);
    unsigned strings = begin(L"StringFileInfo", 0, 1);
    unsigned lang = begin(L"040904B0", 0, 1);
    field(L"FileVersion", L"1.0.73");
    field(L"FileDescription", L"Guest \x03a3");
    field(L"CompanyName", L"Sample publisher");
    finish(lang);
    finish(strings);
    finish(root);
    set32(0x24c, offset - root);
}
static BOOL write_data(const WCHAR *file, DWORD n) {
    HANDLE h = CreateFileW(file, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, 0, NULL);
    if (h == INVALID_HANDLE_VALUE)
        return FALSE;
    DWORD actual = 0;
    BOOL ok = WriteFile(h, image, n, &actual, NULL);
    return CloseHandle(h) && ok && n == actual;
}

int main(void) {
    HMODULE shell = LoadLibraryW(L"shell32.dll"), ole = LoadLibraryW(L"ole32.dll"),
            ps = LoadLibraryW(L"propsys.dll");
    CHECK(shell && ole && ps);
    LOAD(ole, CoInitializeEx);
    LOAD(ole, CoUninitialize);
    LOAD(ole, CoTaskMemFree);
    LOAD(ole, PropVariantClear);
    LOAD(shell, SHCreateItemFromParsingName);
    LOAD(ps, PSGetPropertyKeyFromName);
    CHECK(SUCCEEDED(pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED)));
    WCHAR tmp[MAX_PATH], name[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, tmp) > 0);
    CHECK(GetTempFileNameW(tmp, L"pvs", 0, name) != 0);
    fixture();
    CHECK(offset <= sizeof(image) && write_data(name, sizeof(image)));
    IShellItem2 *item = NULL;
    CHECK(pSHCreateItemFromParsingName(name, NULL, &iid_item, (void **)&item) == S_OK && item);
    PROPERTYKEY keys[3];
    CHECK(pPSGetPropertyKeyFromName(L"System.FileDescription", &keys[0]) == S_OK);
    CHECK(pPSGetPropertyKeyFromName(L"System.FileVersion", &keys[1]) == S_OK);
    CHECK(pPSGetPropertyKeyFromName(L"System.Company", &keys[2]) == S_OK);
    WCHAR *text = NULL;
    CHECK(IShellItem2_GetString(item, &keys[0], &text) == S_OK && text && wcscmp(text, L"Guest \x03a3") == 0);
    pCoTaskMemFree(text);
    PROPVARIANT value = {0};
    CHECK(IShellItem2_GetProperty(item, &keys[2], &value) == S_OK);
    CHECK(value.vt == VT_LPWSTR && wcscmp(value.pwszVal, L"Sample publisher") == 0);
    CHECK(pPropVariantClear(&value) == S_OK);
    IPropertyStore *snapshot = NULL, *fast = NULL;
    CHECK(IShellItem2_GetPropertyStoreForKeys(item, keys, 3, GPS_DEFAULT, &iid_store, (void **)&snapshot) ==
              S_OK &&
          snapshot);
    CHECK(IShellItem2_GetPropertyStoreForKeys(item, keys, 3, GPS_FASTPROPERTIESONLY, &iid_store,
                                              (void **)&fast) == S_OK &&
          fast);
    DWORD count;
    CHECK(IPropertyStore_GetCount(snapshot, &count) == S_OK && count == 3);
    CHECK(IPropertyStore_GetCount(fast, &count) == S_OK && count == 0);
    CHECK(write_data(name, 32));
    text = (WCHAR *)(UINT_PTR)1;
    CHECK(FAILED(IShellItem2_GetString(item, &keys[0], &text)) && !text);
    CHECK(FAILED(IShellItem2_GetProperty(item, &keys[2], &value)) && value.vt == VT_EMPTY);
    CHECK(IPropertyStore_GetValue(snapshot, &keys[1], &value) == S_OK);
    CHECK(value.vt == VT_LPWSTR && wcscmp(value.pwszVal, L"1.0.73") == 0);
    CHECK(pPropVariantClear(&value) == S_OK);
    IPropertyStore_Release(fast);
    IPropertyStore_Release(snapshot);
    IShellItem2_Release(item);
    CHECK(DeleteFileW(name));
    pCoUninitialize();
    CHECK(FreeLibrary(ps) && FreeLibrary(ole) && FreeLibrary(shell));
    puts("propsys version guest OK");
    puts("PASS propsys_version");
    return 0;
}
