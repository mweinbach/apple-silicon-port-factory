#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oaidl.h>

static const IID bag_id = {0x55272a00, 0x42cb, 0x11ce, {0x81, 0x35, 0, 0xaa, 0, 0x4b, 0xb8, 0x51}};
static const WCHAR key_name[] = L"RegBag-{faf18d2e-c732-4e5d-a50f-dcdcbbd66b83}";
static HRESULT logged;
static HRESULT WINAPI error(IErrorLog *self, LPCOLESTR name, EXCEPINFO *info) {
    (void)self;
    if (name && !wcscmp(name, L"missing") && info && !info->wCode)
        logged = info->scode;
    return E_FAIL;
}
static IErrorLogVtbl error_vt = {NULL, NULL, NULL, error};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE util = LoadLibraryW(L"shlwapi.dll");
    HMODULE automation = LoadLibraryW(L"oleaut32.dll");
    CHECK(util && automation);
    HRESULT(WINAPI * make)(HKEY, LPCWSTR, DWORD, REFIID, void **) =
        (void *)GetProcAddress(util, MAKEINTRESOURCEA(471));
    HRESULT(WINAPI * read_long)(IPropertyBag *, LPCWSTR, LONG *) =
        (void *)GetProcAddress(util, MAKEINTRESOURCEA(496));
    BSTR(WINAPI * alloc)(const OLECHAR *, UINT) = (void *)GetProcAddress(automation, "SysAllocStringLen");
    HRESULT(WINAPI * clear)(VARIANT *) = (void *)GetProcAddress(automation, "VariantClear");
    CHECK(make && read_long && alloc && clear);
    CHECK(!GetProcAddress(util, "SHCreatePropertyBagOnRegKey"));

    HKEY root = NULL, key = NULL;
    DWORD disposition = 0;
    CHECK(!RegCreateKeyExW(HKEY_CURRENT_USER, key_name, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                           &root, &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    IPropertyBag *writer = NULL, *reader = NULL;
    CHECK(FAILED(make(root, L"data", STGM_READ, &bag_id, (void **)&reader)) && !reader);
    CHECK(make(root, L"data", STGM_READWRITE, &bag_id, (void **)&writer) == S_OK && writer);
    CHECK(!RegOpenKeyExW(root, L"data", 0, KEY_READ | KEY_SET_VALUE, &key));
    CHECK(make(key, NULL, STGM_READ, &bag_id, (void **)&reader) == S_OK && reader);
    CHECK(!RegCloseKey(root));
    VARIANT v = {0};
    V_VT(&v) = VT_I4;
    V_I4(&v) = -77;
    CHECK(FAILED(IPropertyBag_Write(reader, L"number", &v)));
    CHECK(IPropertyBag_Write(writer, L"number", &v) == S_OK);
    DWORD bits = 0, size = sizeof(bits), type = 0;
    CHECK(!RegQueryValueExW(key, L"NUMBER", NULL, &type, (BYTE *)&bits, &size));
    CHECK(type == REG_DWORD && size == 4 && bits == (DWORD)-77);
    bits = 57;
    CHECK(!RegSetValueExW(key, L"number", 0, REG_DWORD, (const BYTE *)&bits, 4));
    LONG value = 0;
    CHECK(read_long(reader, L"number", &value) == S_OK && value == 57);
    IErrorLog log = {&error_vt};
    HRESULT hr = IPropertyBag_Read(reader, L"missing", &v, &log);
    CHECK(hr == HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND) && logged == hr && V_I4(&v) == -77);

    V_VT(&v) = VT_BSTR;
    V_BSTR(&v) = alloc(L"A\0Z", 3);
    CHECK(V_BSTR(&v) && IPropertyBag_Write(writer, L"word", &v) == S_OK);
    CHECK(clear(&v) == S_OK);
    CHECK(!RegCloseKey(key));
    CHECK(IPropertyBag_Release(writer) == 0);
    CHECK(IPropertyBag_Read(reader, L"word", &v, NULL) == S_OK);
    CHECK(V_VT(&v) == VT_BSTR && V_BSTR(&v) && !memcmp(V_BSTR(&v), L"A\0Z", 8));
    CHECK(clear(&v) == S_OK && IPropertyBag_Release(reader) == 0);
    CHECK(!RegDeleteTreeW(HKEY_CURRENT_USER, key_name));
    puts("PASS shlwapi_regbag");
    return 0;
}
